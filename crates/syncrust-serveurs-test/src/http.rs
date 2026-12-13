//! Récepteur HTTP de test : HTTP/1.1 minimal, une requête par connexion,
//! 127.0.0.1 seulement. Chaque requête reçue est conservée (relecture par
//! [`crate::Serveurs::requetes_recues`]) puis répondue selon [`PannesHttp`].

use crate::{verrou, GardeSession, Partage};
use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Taille maximale du corps d'une requête (1 Mio).
pub const CORPS_MAX: usize = 1024 * 1024;
const ENTETES_MAX: usize = 64 * 1024;
/// Requêtes conservées en mémoire (les plus anciennes sont oubliées).
const CONSERVEES: usize = 500;
const DUREE_MAX: Duration = Duration::from_secs(15);

/// Requête reçue. `Authorization` est masqué : `Bearer ***(n)`, où `n` est la
/// longueur du jeton.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequeteRecue {
    pub methode: String,
    /// Chemin et requête, bruts.
    pub chemin: String,
    pub en_tetes: Vec<(String, String)>,
    pub corps: String,
}

/// Réponses injectables du récepteur HTTP.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PannesHttp {
    /// Statut renvoyé (défaut : 200).
    pub statut: Option<u16>,
    /// Temporisation avant la réponse (un client à délai court échoue).
    pub delai_ms: u32,
    /// La requête est lue et conservée, puis la connexion est coupée sans
    /// réponse.
    pub refuser: bool,
    /// Réponse 302 vers un autre chemin du récepteur.
    pub rediriger: bool,
    /// Les N premières requêtes reçoivent un 500, les suivantes la réponse
    /// normale.
    pub echecs_avant_succes: u32,
}

/// État du récepteur, dans [`Partage`].
pub(crate) struct EtatHttp {
    pannes: Mutex<PannesHttp>,
    echecs_restants: AtomicU32,
    requetes: Mutex<VecDeque<RequeteRecue>>,
}

impl EtatHttp {
    pub(crate) fn nouveau() -> EtatHttp {
        EtatHttp {
            pannes: Mutex::new(PannesHttp::default()),
            echecs_restants: AtomicU32::new(0),
            requetes: Mutex::new(VecDeque::new()),
        }
    }

    pub(crate) fn pannes(&self) -> PannesHttp {
        verrou(&self.pannes).clone()
    }

    pub(crate) fn configurer(&self, p: PannesHttp) {
        self.echecs_restants
            .store(p.echecs_avant_succes, Ordering::SeqCst);
        *verrou(&self.pannes) = p;
    }

    pub(crate) fn requetes(&self, vider: bool) -> Vec<RequeteRecue> {
        let mut g = verrou(&self.requetes);
        if vider {
            g.drain(..).collect()
        } else {
            g.iter().cloned().collect()
        }
    }

    fn enregistrer(&self, r: RequeteRecue) {
        let mut g = verrou(&self.requetes);
        if g.len() >= CONSERVEES {
            g.pop_front();
        }
        g.push_back(r);
    }
}

pub(crate) fn lancer(p: Arc<Partage>, l: TcpListener) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let _ = l.set_nonblocking(true);
        while !p.arretee() {
            match l.accept() {
                Ok((flux, _)) => {
                    let garde = GardeSession::nouvelle(&p);
                    let p2 = p.clone();
                    std::thread::spawn(move || {
                        let _garde = garde;
                        let _ = session(&p2, flux);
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

fn masquer(nom: &str, valeur: &str) -> String {
    if nom.eq_ignore_ascii_case("authorization") || nom.eq_ignore_ascii_case("proxy-authorization")
    {
        match valeur.split_once(' ') {
            Some((schema, reste)) => format!("{schema} ***({})", reste.trim().len()),
            None => format!("***({})", valeur.len()),
        }
    } else {
        valeur.to_string()
    }
}

fn attendre(p: &Partage, ms: u32) {
    let fin = Instant::now() + Duration::from_millis(u64::from(ms));
    while Instant::now() < fin && !p.arretee() {
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn reponse(flux: &mut TcpStream, statut: u16, extra: &str, corps: &str) -> std::io::Result<()> {
    let raison = match statut {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        302 => "Found",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    };
    let corps = if statut == 204 { "" } else { corps };
    write!(
        flux,
        "HTTP/1.1 {statut} {raison}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n{corps}",
        corps.len()
    )?;
    flux.flush()
}

/// Lit jusqu'à la fin des en-têtes ; renvoie (en-têtes bruts, début du corps).
fn lire_entetes(flux: &mut TcpStream, debut: Instant) -> std::io::Result<(String, Vec<u8>)> {
    let mut tampon = Vec::new();
    let mut bloc = [0u8; 4096];
    loop {
        if let Some(i) = tampon.windows(4).position(|w| w == b"\r\n\r\n") {
            let reste = tampon[i + 4..].to_vec();
            return Ok((String::from_utf8_lossy(&tampon[..i]).into_owned(), reste));
        }
        if tampon.len() > ENTETES_MAX || debut.elapsed() > DUREE_MAX {
            return Err(ErrorKind::InvalidData.into());
        }
        match flux.read(&mut bloc) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(n) => tampon.extend_from_slice(&bloc[..n]),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => return Err(e),
        }
    }
}

fn lire_exact(
    flux: &mut TcpStream,
    mut deja: Vec<u8>,
    n: usize,
    debut: Instant,
) -> std::io::Result<Vec<u8>> {
    let mut bloc = [0u8; 8192];
    while deja.len() < n {
        if debut.elapsed() > DUREE_MAX {
            return Err(ErrorKind::TimedOut.into());
        }
        match flux.read(&mut bloc) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(k) => deja.extend_from_slice(&bloc[..k]),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => return Err(e),
        }
    }
    deja.truncate(n);
    Ok(deja)
}

/// Corps en `Transfer-Encoding: chunked` (extensions et suites ignorées).
fn lire_chunked(
    flux: &mut TcpStream,
    mut tampon: Vec<u8>,
    debut: Instant,
) -> std::io::Result<Option<Vec<u8>>> {
    let mut corps = Vec::new();
    let mut bloc = [0u8; 8192];
    loop {
        // Taille du prochain morceau.
        let ligne_fin = loop {
            if let Some(i) = tampon.windows(2).position(|w| w == b"\r\n") {
                break i;
            }
            if debut.elapsed() > DUREE_MAX || tampon.len() > 1024 {
                return Err(ErrorKind::InvalidData.into());
            }
            match flux.read(&mut bloc) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(k) => tampon.extend_from_slice(&bloc[..k]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(e) => return Err(e),
            }
        };
        let ligne = String::from_utf8_lossy(&tampon[..ligne_fin]).into_owned();
        let taille = usize::from_str_radix(ligne.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|_| std::io::Error::from(ErrorKind::InvalidData))?;
        tampon.drain(..ligne_fin + 2);
        if taille == 0 {
            return Ok(Some(corps));
        }
        if corps.len() + taille > CORPS_MAX {
            return Ok(None);
        }
        while tampon.len() < taille + 2 {
            if debut.elapsed() > DUREE_MAX {
                return Err(ErrorKind::TimedOut.into());
            }
            match flux.read(&mut bloc) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(k) => tampon.extend_from_slice(&bloc[..k]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(e) => return Err(e),
            }
        }
        corps.extend_from_slice(&tampon[..taille]);
        tampon.drain(..taille + 2);
    }
}

fn session(p: &Arc<Partage>, mut flux: TcpStream) -> std::io::Result<()> {
    flux.set_nonblocking(false)?;
    flux.set_read_timeout(Some(Duration::from_millis(250)))?;
    flux.set_write_timeout(Some(Duration::from_secs(10)))?;
    let debut = Instant::now();
    let (tete, reste) = lire_entetes(&mut flux, debut)?;
    let mut lignes = tete.split("\r\n");
    let premiere = lignes.next().unwrap_or("");
    let mut mots = premiere.split(' ');
    let (methode, chemin) = (
        mots.next().unwrap_or("").to_string(),
        mots.next().unwrap_or("").to_string(),
    );
    if methode.is_empty() || chemin.is_empty() {
        return reponse(&mut flux, 400, "", "requête invalide");
    }
    let en_tetes_bruts: Vec<(String, String)> = lignes
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_string(), v.trim().to_string()))
        .collect();
    let valeur = |nom: &str| {
        en_tetes_bruts
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(nom))
            .map(|(_, v)| v.as_str())
    };
    if valeur("expect").is_some_and(|v| v.eq_ignore_ascii_case("100-continue")) {
        flux.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
    }
    let corps = if valeur("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        lire_chunked(&mut flux, reste, debut)?
    } else {
        let n: usize = valeur("content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if n > CORPS_MAX {
            None
        } else {
            Some(lire_exact(&mut flux, reste, n, debut)?)
        }
    };
    let Some(corps) = corps else {
        return reponse(&mut flux, 413, "", "corps trop grand (1 Mio au plus)");
    };
    let en_tetes = en_tetes_bruts
        .iter()
        .map(|(n, v)| (n.clone(), masquer(n, v)))
        .collect();
    p.http.enregistrer(RequeteRecue {
        methode,
        chemin,
        en_tetes,
        corps: String::from_utf8_lossy(&corps).into_owned(),
    });

    let pannes = p.http.pannes();
    attendre(p, pannes.delai_ms);
    if pannes.refuser {
        // Fermeture sans réponse.
        return Ok(());
    }
    if pannes.rediriger {
        let hote = valeur("host").unwrap_or("127.0.0.1");
        let extra = format!("Location: http://{hote}/redirige\r\n");
        return reponse(&mut flux, 302, &extra, "redirection");
    }
    // Décrément sans passer sous zéro. Boucle explicite : `fetch_update` est
    // déprécié sur les compilateurs récents et `try_update` dépasse la MSRV.
    let compteur = &p.http.echecs_restants;
    let mut n = compteur.load(Ordering::SeqCst);
    let echec = loop {
        if n == 0 {
            break false;
        }
        match compteur.compare_exchange(n, n - 1, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => break true,
            Err(actuel) => n = actuel,
        }
    };
    if echec {
        return reponse(&mut flux, 500, "", "échec injecté");
    }
    reponse(&mut flux, pannes.statut.unwrap_or(200), "", "ok")
}
