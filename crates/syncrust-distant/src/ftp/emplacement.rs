//! Emplacement FTP/FTPS : implémentation du trait `Emplacement` (voir le
//! module parent pour les règles).

use super::liste::{formater_date, lire_list, lire_mlsd, reponse_mdtm, Ligne, LigneListe};
use super::{connecter, est_coupure, Flux, Fonctions, Parametres};
use crate::noms;
use crate::tls::ConfigTls;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use suppaftp::{FtpError, FtpResult, Status, TransferStream};
use syncrust_core::distant::memoire::{SUFFIXE_MISE_DE_COTE, SUFFIXE_TEMPORAIRE};
use syncrust_core::{
    Capacites, Ecriture, ElementDistant, Emplacement, ErreurEmplacement, Filtre, Journal,
    MetaSource, ModeListe, NatureElement, OptionsEcriture, PoseDate, ResultatScan, Source,
};

/// Inactivité au-delà de laquelle un `NOOP` vérifie la connexion.
const INACTIVITE_NOOP: Duration = Duration::from_secs(30);
/// Taille maximale comparée lors du contrôle de recouvrement d'une reprise.
const RECOUVREMENT_MAX: u64 = 1024 * 1024;
/// Écart toléré entre la date posée et la date relue (secondes).
const ECART_DATE_MAX: i64 = 1;

/// Méthode de pose de la date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Methode {
    Mfmt,
    SiteUtime,
    Mdtm,
}

type Res<T> = std::result::Result<T, ErreurEmplacement>;

/// Emplacement FTP ou FTPS connecté.
pub struct EmplacementFtp {
    p: Parametres,
    flux: Option<Flux>,
    fonctions: Fonctions,
    /// Chemin absolu de la racine sur le serveur (`~` résolu).
    racine: String,
    /// Simulation ou plan : toute écriture est refusée (défense en profondeur).
    sans_ecriture: bool,
    derniere_activite: Instant,
    reconnexions: u32,
    /// Détails pour le journal, vidés par `finaliser` et `lister`.
    messages: Vec<String>,
    /// Avertissements qui comptent (rapport et code de retour), vidés par
    /// `prendre_avertissements`. Les détails de dates restent dans `messages` :
    /// le rapport n'en a que l'agrégat de l'exécuteur.
    signalements: Vec<String>,
    /// Nature des éléments connus (chemin relatif traduit → dossier ?).
    natures: HashMap<String, bool>,
    /// Dossiers existants connus (chemins absolus du serveur).
    dossiers: HashSet<String>,
    /// Méthodes de pose qui ont échoué (non réessayées).
    methodes_en_echec: Vec<Methode>,
    /// `Capacites::dates_exactes` : dates posées conservées et lues à la seconde.
    dates_exactes: bool,
    /// La première pose de la connexion a été relue.
    relue: bool,
    /// Plus aucune pose tentée (échec ou relecture différente).
    pose_abandonnee: bool,
    /// Code de la dernière réponse de refus du serveur (`avec`), `None` après
    /// un succès ou une erreur sans code : distingue « absent » (550) des
    /// autres refus.
    dernier_code: Option<u32>,
}

impl std::fmt::Debug for EmplacementFtp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmplacementFtp")
            .field("p", &self.p)
            .field("connecte", &self.flux.is_some())
            .finish()
    }
}

fn normaliser(chemin: &str) -> String {
    chemin.trim_matches('/').to_string()
}

fn parent(chemin: &str) -> &str {
    chemin.rsplit_once('/').map(|(p, _)| p).unwrap_or("")
}

fn secondes(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs_f64().ceil() as i64),
    }
}

fn joindre(base: &str, rel: &str) -> String {
    if rel.is_empty() {
        base.to_string()
    } else if base.ends_with('/') {
        format!("{base}{rel}")
    } else {
        format!("{base}/{rel}")
    }
}

impl EmplacementFtp {
    /// Connexion initiale (un seul essai : un échec est une erreur avant le scan).
    pub(crate) fn ouvrir(p: Parametres, sans_ecriture: bool) -> std::result::Result<Self, String> {
        let (flux, fonctions, courant) = connecter(&p).map_err(|e| e.message)?;
        let racine = match p.cible.chemin.strip_prefix('~') {
            Some(reste) => {
                let base = if courant.is_empty() {
                    "/"
                } else {
                    courant.as_str()
                };
                joindre(base, reste.trim_start_matches('/'))
            }
            None => p.cible.chemin.clone(),
        };
        let lecture_seconde = match p.options.liste {
            ModeListe::List => fonctions.mdtm && p.options.mdtm_par_fichier,
            ModeListe::Mlsd => true,
            ModeListe::Auto => fonctions.mlsd || (fonctions.mdtm && p.options.mdtm_par_fichier),
        };
        let pose_annoncee = match p.options.pose_date {
            PoseDate::Aucune => false,
            PoseDate::Auto | PoseDate::Mfmt => fonctions.mfmt,
            // SITE UTIME et MDTM ne s'annoncent pas : confirmés par la relecture.
            PoseDate::SiteUtime | PoseDate::Mdtm => false,
        };
        Ok(EmplacementFtp {
            dates_exactes: pose_annoncee && lecture_seconde,
            relue: false,
            pose_abandonnee: p.options.pose_date == PoseDate::Aucune,
            p,
            flux: Some(flux),
            fonctions,
            racine,
            sans_ecriture,
            derniere_activite: Instant::now(),
            reconnexions: 0,
            messages: Vec::new(),
            signalements: Vec::new(),
            natures: HashMap::new(),
            dossiers: HashSet::new(),
            methodes_en_echec: Vec::new(),
            dernier_code: None,
        })
    }

    pub(crate) fn tls(&self) -> Option<&ConfigTls> {
        self.p.tls.as_ref()
    }

    fn desc(&self) -> String {
        self.p.cible.description()
    }

    fn perdue(&self, detail: &str) -> ErreurEmplacement {
        ErreurEmplacement::fatale(format!(
            "connexion perdue avec {} : exécution interrompue ({})",
            self.desc(),
            self.p.masquer(detail)
        ))
    }

    fn simple(&self, contexte: &str, e: &FtpError) -> ErreurEmplacement {
        ErreurEmplacement::simple(format!("{contexte} : {}", self.p.masquer(&e.to_string())))
    }

    fn pause(&self) {
        if self.p.options.pause_s > 0 {
            std::thread::sleep(Duration::from_secs(u64::from(self.p.options.pause_s)));
        }
    }

    /// Reconnexion après une perte (au plus `essais` tentatives, `pause_s`
    /// avant chacune) ; échec : erreur fatale.
    fn reconnecter(&mut self) -> Res<()> {
        let mut derniere = String::from("aucune tentative (essais = 0)");
        for _ in 0..self.p.options.essais {
            self.pause();
            match connecter(&self.p) {
                Ok((flux, fonctions, _)) => {
                    self.flux = Some(flux);
                    self.fonctions = fonctions;
                    self.reconnexions += 1;
                    self.derniere_activite = Instant::now();
                    return Ok(());
                }
                Err(e) if e.definitif => return Err(self.perdue(&e.message)),
                Err(e) => derniere = e.message,
            }
        }
        Err(self.perdue(&derniere))
    }

    /// Connexion utilisable : reconnecte si elle est perdue, vérifie par
    /// `NOOP` après une longue inactivité.
    fn assurer(&mut self) -> Res<()> {
        if let Some(f) = self.flux.as_mut() {
            if self.derniere_activite.elapsed() > INACTIVITE_NOOP && f.noop().is_err() {
                self.flux = None;
            }
        }
        if self.flux.is_none() {
            self.reconnecter()?;
        }
        Ok(())
    }

    /// Exécute `op` sur la connexion ; une coupure provoque une reconnexion et
    /// un nouvel essai (au plus `essais` fois), puis une erreur fatale. Un refus
    /// du serveur est une erreur simple (message masqué, préfixé de `contexte`).
    fn avec<R>(&mut self, contexte: &str, mut op: impl FnMut(&mut Flux) -> FtpResult<R>) -> Res<R> {
        let mut coupures = 0u32;
        loop {
            self.assurer()?;
            let Some(f) = self.flux.as_mut() else {
                return Err(self.perdue("connexion absente"));
            };
            match op(f) {
                Ok(r) => {
                    self.derniere_activite = Instant::now();
                    self.dernier_code = None;
                    return Ok(r);
                }
                Err(e) if est_coupure(&e) => {
                    self.dernier_code = None;
                    self.flux = None;
                    coupures += 1;
                    if coupures > self.p.options.essais {
                        return Err(self.perdue(&e.to_string()));
                    }
                }
                Err(e) => {
                    self.derniere_activite = Instant::now();
                    self.dernier_code = match &e {
                        FtpError::UnexpectedResponse(r) => Some(r.status.code()),
                        _ => None,
                    };
                    return Err(self.simple(contexte, &e));
                }
            }
        }
    }

    /// Chemin absolu sur le serveur d'un chemin relatif du moteur (retraduit).
    fn distant(&self, rel: &str) -> Res<String> {
        let rel = normaliser(rel);
        // CR, LF ou NUL dans un nom permettrait d'injecter une commande FTP ;
        // `.` et `..` sortiraient de la racine (comme SFTP `chemin()`).
        if rel
            .split('/')
            .any(|c| c == "." || c == ".." || c.chars().any(char::is_control))
        {
            return Err(ErreurEmplacement::simple(format!(
                "chemin invalide : {rel:?}"
            )));
        }
        let serveur = if self.p.options.traduire_noms {
            noms::chemin_vers_serveur(&rel).map_err(ErreurEmplacement::simple)?
        } else {
            rel
        };
        Ok(joindre(&self.racine, &serveur))
    }

    fn refuser_si_simulation(&self, operation: &str) -> Res<()> {
        if self.sans_ecriture {
            return Err(ErreurEmplacement::simple(format!(
                "{operation} refusé : simulation ou plan, aucune écriture sur {}",
                self.desc()
            )));
        }
        Ok(())
    }

    /// Le dernier refus du serveur prouve-t-il l'absence (550) ?
    fn refus_absent(&self) -> bool {
        self.dernier_code == Some(550)
    }

    /// Taille d'un fichier (`SIZE`) ; `None` s'il est absent ou n'est pas un
    /// fichier (réponse 550). Un autre refus est une erreur : jamais pris pour
    /// une absence.
    fn taille_abs(&mut self, chemin: &str) -> Res<Option<u64>> {
        let c = chemin.to_string();
        match self.avec(&format!("taille de {chemin}"), |f| f.size(&c)) {
            Ok(n) => Ok(Some(n as u64)),
            Err(e) if e.fatale => Err(e),
            Err(_) if self.refus_absent() => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Le dossier existe-t-il (`CWD`) ? Faux seulement sur une réponse 550 ;
    /// un autre refus est une erreur.
    fn dossier_existe_abs(&mut self, chemin: &str) -> Res<bool> {
        if self.dossiers.contains(chemin) {
            return Ok(true);
        }
        let c = chemin.to_string();
        match self.avec(&format!("accès au dossier {chemin}"), |f| f.cwd(&c)) {
            Ok(()) => {
                self.dossiers.insert(chemin.to_string());
                Ok(true)
            }
            Err(e) if e.fatale => Err(e),
            Err(_) if self.refus_absent() => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn existe_abs(&mut self, chemin: &str) -> Res<bool> {
        Ok(self.taille_abs(chemin)?.is_some() || self.dossier_existe_abs(chemin)?)
    }

    /// `mkdir -p` d'un chemin absolu.
    fn creer_dossiers_abs(&mut self, chemin: &str) -> Res<()> {
        if chemin.is_empty() || chemin == "/" || self.dossiers.contains(chemin) {
            return Ok(());
        }
        let mut courant = String::new();
        for c in chemin.split('/').filter(|c| !c.is_empty()) {
            courant.push('/');
            courant.push_str(c);
            if self.dossiers.contains(&courant) {
                continue;
            }
            let d = courant.clone();
            match self.avec(&courant, |f| f.mkdir(&d)) {
                Ok(()) => {
                    self.dossiers.insert(courant.clone());
                }
                Err(e) if e.fatale => return Err(e),
                Err(e) => {
                    if !self.dossier_existe_abs(&courant)? {
                        return Err(ErreurEmplacement::simple(format!(
                            "création du dossier {courant} impossible ({e})"
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    fn renommer_abs(&mut self, de: &str, vers: &str) -> Res<()> {
        let (a, b) = (de.to_string(), vers.to_string());
        let contexte = format!("renommage de {de} en {vers}");
        let mut tentative = 0;
        self.avec(&contexte, |f| {
            tentative += 1;
            match f.rename(&a, &b) {
                // Après une reconnexion, le renommage a pu aboutir avant la coupure.
                Err(FtpError::UnexpectedResponse(_)) if tentative > 1 => {
                    if f.size(&b).is_ok() && f.size(&a).is_err() {
                        Ok(())
                    } else {
                        f.rename(&a, &b)
                    }
                }
                r => r,
            }
        })
    }

    fn supprimer_fichier_abs(&mut self, chemin: &str) -> Res<()> {
        let c = chemin.to_string();
        self.avec(&format!("suppression de {chemin}"), |f| f.rm(&c))
    }

    /// Éléments d'une liste. Une seule ligne non reconnue rend le dossier
    /// illisible (erreur non fatale : le scan l'écarte des deux côtés, avec
    /// un avertissement) : ignorer la ligne ferait passer l'élément pour
    /// absent du serveur, donc copié par-dessus ou, en synchro, supprimé.
    fn retenir_lignes(
        chemin: &str,
        brut: &[String],
        lire: impl Fn(&str) -> Ligne,
    ) -> Res<Vec<LigneListe>> {
        let mut sortie = Vec::with_capacity(brut.len());
        for l in brut {
            match lire(l) {
                Ligne::Element(e) => sortie.push(e),
                Ligne::Ignoree => {}
                Ligne::Illisible => {
                    let ligne: String = l.trim_end().chars().take(120).collect();
                    return Err(ErreurEmplacement::simple(format!(
                        "liste de {chemin} : ligne non reconnue « {ligne} »"
                    )));
                }
            }
        }
        Ok(sortie)
    }

    /// Liste brute d'un dossier absolu (MLSD ou LIST).
    fn lignes(&mut self, chemin: &str) -> Res<Vec<LigneListe>> {
        let mlsd = match self.p.options.liste {
            ModeListe::Mlsd => true,
            ModeListe::List => false,
            ModeListe::Auto => self.fonctions.mlsd,
        };
        let c = chemin.to_string();
        if mlsd {
            match self.avec(chemin, |f| f.mlsd(Some(&c))) {
                Ok(l) => return Self::retenir_lignes(chemin, &l, lire_mlsd),
                Err(e) if e.fatale || self.p.options.liste == ModeListe::Mlsd => return Err(e),
                Err(e) => {
                    // MLSD annoncé mais refusé : repli sur LIST pour la suite.
                    let refus = e.message.contains("[500]") || e.message.contains("[502]");
                    if !refus {
                        return Err(e);
                    }
                    self.fonctions.mlsd = false;
                    self.messages.push(format!(
                        "{} : MLSD refusé, repli sur LIST (dates à la minute)",
                        self.desc()
                    ));
                }
            }
        }
        // LIST après CWD : pas d'argument (noms commençant par « - » ou
        // contenant des espaces sûrs sur tous les serveurs).
        let brut = self.avec(chemin, |f| {
            f.cwd(&c)?;
            f.list(None)
        })?;
        let maintenant = secondes(SystemTime::now());
        let mut sortie = Self::retenir_lignes(chemin, &brut, |l| lire_list(l, maintenant))?;
        if self.p.options.mdtm_par_fichier {
            for l in sortie
                .iter_mut()
                .filter(|l| l.nature == NatureElement::Fichier)
            {
                let f_abs = joindre(chemin, &l.nom);
                let commande = format!("MDTM {f_abs}");
                match self.avec(&f_abs, |f| f.custom_command(&commande, &[Status::File])) {
                    Ok(r) => {
                        if let Some(t) = reponse_mdtm(&String::from_utf8_lossy(&r.body)) {
                            l.mtime = Some(t);
                            l.date_approx = false;
                            l.date_au_jour = false;
                        }
                    }
                    Err(e) if e.fatale => return Err(e),
                    Err(_) => {}
                }
            }
        }
        Ok(sortie)
    }

    /// Pose la date (secondes Unix UTC) sur un fichier absolu par la chaîne
    /// MFMT → SITE UTIME → MDTM en écriture. `Ok(false)` : aucune méthode.
    fn poser_date_abs(&mut self, chemin: &str, mtime: i64) -> Res<bool> {
        if self.pose_abandonnee {
            return Ok(false);
        }
        let candidates: Vec<Methode> = match self.p.options.pose_date {
            PoseDate::Aucune => vec![],
            PoseDate::Mfmt => vec![Methode::Mfmt],
            PoseDate::SiteUtime => vec![Methode::SiteUtime],
            PoseDate::Mdtm => vec![Methode::Mdtm],
            PoseDate::Auto => {
                let mut v = Vec::new();
                if self.fonctions.mfmt {
                    v.push(Methode::Mfmt);
                }
                v.extend([Methode::SiteUtime, Methode::Mdtm]);
                v
            }
        };
        let d = formater_date(mtime + self.p.options.decalage_dates_s);
        for m in candidates {
            if self.methodes_en_echec.contains(&m) {
                continue;
            }
            let commandes = match m {
                Methode::Mfmt => vec![format!("MFMT {d} {chemin}")],
                Methode::SiteUtime => vec![
                    format!("SITE UTIME {d} {chemin}"),
                    format!("SITE UTIME {chemin} {d} {d} {d} UTC"),
                ],
                Methode::Mdtm => vec![format!("MDTM {d} {chemin}")],
            };
            for c in commandes {
                let attendus = [
                    Status::File,
                    Status::CommandOk,
                    Status::RequestedFileActionOk,
                ];
                match self.avec(chemin, |f| f.custom_command(&c, &attendus)) {
                    Ok(_) => return Ok(true),
                    Err(e) if e.fatale => return Err(e),
                    Err(_) => {}
                }
            }
            self.methodes_en_echec.push(m);
        }
        self.pose_abandonnee = true;
        self.dates_exactes = false;
        self.messages.push(format!(
            "{} : le serveur n'a pas accepté la pose de la date de modification : comparaison \
             par la table des dates pour la suite",
            self.desc()
        ));
        Ok(false)
    }

    /// Relit la date d'un fichier (`MDTM`), corrigée du décalage.
    fn lire_date_abs(&mut self, chemin: &str) -> Res<Option<i64>> {
        let commande = format!("MDTM {chemin}");
        match self.avec(chemin, |f| f.custom_command(&commande, &[Status::File])) {
            Ok(r) => Ok(reponse_mdtm(&String::from_utf8_lossy(&r.body))
                .map(|t| t - self.p.options.decalage_dates_s)),
            Err(e) if e.fatale => Err(e),
            Err(_) => Ok(None),
        }
    }

    /// Contrôle par relecture de la première date posée de l'exécution.
    fn prouver_dates(&mut self, chemin: &str, voulue: i64) -> Res<bool> {
        let lue = self.lire_date_abs(chemin)?;
        let ok = match lue {
            Some(t) if (t - voulue).abs() <= ECART_DATE_MAX => true,
            Some(t) => {
                let ecart = t - voulue;
                let mut m = format!(
                    "{} : le serveur n'a pas conservé la date posée (écart de {ecart} s) : \
                     comparaison par la table des dates",
                    self.desc()
                );
                let heures = (ecart as f64 / 3600.0).round() as i64;
                if heures != 0 && (ecart - heures * 3600).abs() <= 2 {
                    m.push_str(&format!(
                        " ; serveur en heure locale ? essayez decalage_dates_s = {}",
                        self.p.options.decalage_dates_s + heures * 3600
                    ));
                }
                self.messages.push(m);
                false
            }
            None => {
                self.messages.push(format!(
                    "{} : date posée impossible à relire (MDTM) : comparaison par la table des \
                     dates",
                    self.desc()
                ));
                false
            }
        };
        self.relue = true;
        if ok {
            self.dates_exactes = true;
        } else {
            self.dates_exactes = false;
            self.pose_abandonnee = true;
        }
        Ok(ok)
    }

    /// Contrôle de recouvrement d'une reprise : les derniers octets du
    /// temporaire sont-ils ceux de la source ?
    fn recouvrement(&mut self, tmp: &str, n: u64, source: &mut dyn Source) -> Res<bool> {
        let k = n.min(RECOUVREMENT_MAX);
        let mut attendu = vec![0u8; k as usize];
        if source
            .repositionner(n - k)
            .and_then(|_| source.read_exact(&mut attendu))
            .is_err()
        {
            return Ok(false);
        }
        let c = tmp.to_string();
        let lu = self.avec(tmp, |f| {
            f.resume_transfer((n - k) as usize)?;
            let mut s = f.retr_as_stream(&c)?;
            let mut tampon = vec![0u8; k as usize];
            let r = s.read_exact(&mut tampon);
            let fin = s.finish();
            r.map_err(FtpError::ConnectionError)?;
            fin?;
            Ok(tampon)
        });
        match lu {
            Ok(t) => Ok(t == attendu),
            Err(e) if e.fatale => Err(e),
            Err(_) => Ok(false),
        }
    }

    /// Envoie `source` dans `tmp` à partir de `depart`, avec reprises après
    /// coupure. Renvoie la taille finale et la position de la première reprise
    /// de l'exécution (0 si aucune).
    fn transferer(&mut self, tmp: &str, source: &mut dyn Source, depart: u64) -> Res<(u64, u64)> {
        let lecture =
            |e: std::io::Error| ErreurEmplacement::simple(format!("lecture de la source : {e}"));
        let mut confirme = depart;
        let mut premiere = 0u64;
        let mut coupures = 0u32;
        source.repositionner(depart).map_err(lecture)?;
        let mut tampon = vec![0u8; 64 * 1024];
        loop {
            let c = tmp.to_string();
            let ajout = confirme > 0;
            let mut flux = self.avec(tmp, |f| {
                if ajout {
                    f.append_with_stream(&c)
                } else {
                    f.put_with_stream(&c)
                }
            })?;
            let mut envoyes = confirme;
            let mut coupure = None;
            loop {
                let n = match source.read(&mut tampon) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        drop(flux);
                        return Err(lecture(e));
                    }
                };
                if let Err(e) = flux.write_all(&tampon[..n]) {
                    coupure = Some(e.to_string());
                    break;
                }
                envoyes += n as u64;
            }
            let coupure = match coupure {
                None => match flux
                    .flush()
                    .map_err(FtpError::ConnectionError)
                    .and_then(|_| flux.finish())
                {
                    Ok(()) => {
                        self.derniere_activite = Instant::now();
                        return Ok((envoyes, premiere));
                    }
                    Err(e) if est_coupure(&e) => e.to_string(),
                    Err(e) => return Err(self.simple(&format!("envoi de {tmp}"), &e)),
                },
                Some(m) => {
                    drop(flux);
                    m
                }
            };
            // Coupure : reconnexion, position confirmée par SIZE, reprise.
            self.flux = None;
            coupures += 1;
            if coupures > self.p.options.essais {
                return Err(ErreurEmplacement::simple(format!(
                    "{tmp} : transfert coupé après {envoyes} octet(s), {} reconnexion(s) ({})",
                    coupures - 1,
                    self.p.masquer(&coupure)
                )));
            }
            let position = if self.p.options.reprise {
                self.taille_abs(tmp)?.unwrap_or(0).min(envoyes)
            } else {
                self.assurer()?;
                0
            };
            if premiere == 0 && position > 0 {
                premiere = position;
            }
            confirme = position;
            source.repositionner(position).map_err(lecture)?;
        }
    }

    fn noter_nature(&mut self, rel: &str, dossier: bool) {
        self.natures.insert(normaliser(rel), dossier);
    }

    fn oublier(&mut self, rel: &str) {
        let rel = normaliser(rel);
        let prefixe = format!("{rel}/");
        self.natures
            .retain(|k, _| k != &rel && !k.starts_with(&prefixe));
    }
}

impl Drop for EmplacementFtp {
    fn drop(&mut self) {
        if let Some(mut f) = self.flux.take() {
            let _ = f.quit();
        }
    }
}

impl Emplacement for EmplacementFtp {
    fn description(&self) -> String {
        self.desc()
    }

    fn lister(&mut self, filtre: &Filtre) -> syncrust_core::Result<ResultatScan> {
        let mut r = syncrust_core::distant::scan::parcourir_arborescence(self, filtre)?;
        r.avertissements.append(&mut self.messages);
        Ok(r)
    }

    fn creer_dossier(&mut self, chemin: &str) -> Res<()> {
        self.refuser_si_simulation("création de dossier")?;
        let abs = self.distant(chemin)?;
        self.creer_dossiers_abs(&abs)?;
        let rel = normaliser(chemin);
        let mut courant = String::new();
        for c in rel.split('/').filter(|c| !c.is_empty()) {
            if !courant.is_empty() {
                courant.push('/');
            }
            courant.push_str(c);
            self.natures.insert(courant.clone(), true);
        }
        Ok(())
    }

    fn ecrire_fichier(
        &mut self,
        chemin: &str,
        source: &mut dyn Source,
        meta: &MetaSource,
        options: &OptionsEcriture,
    ) -> Res<Ecriture> {
        self.refuser_si_simulation("écriture")?;
        let rel = normaliser(chemin);
        if rel.is_empty() {
            return Err(ErreurEmplacement::simple("écriture : chemin vide"));
        }
        if self.natures.get(&rel) == Some(&true) {
            return Err(ErreurEmplacement::simple(format!(
                "{rel} existe et n'est pas un fichier"
            )));
        }
        let fin = self.distant(&rel)?;
        let dossier = parent(&fin).to_string();
        self.creer_dossiers_abs(&dossier)?;
        let tmp = format!("{fin}{SUFFIXE_TEMPORAIRE}");
        let reco0 = self.reconnexions;

        // 1. Reprise d'une exécution précédente, si autorisée et recouvrante.
        let mut depart = 0;
        if options.reprise_autorisee && self.p.options.reprise {
            if let Some(n) = self.taille_abs(&tmp)? {
                if n > 0 && n < meta.taille && self.recouvrement(&tmp, n, source)? {
                    depart = n;
                }
            }
        }
        // 2. Temporaire. Une coupure définitive laisse le temporaire (reprise
        // possible) ; le fichier final est intact.
        let (octets, premiere) = self.transferer(&tmp, source, depart)?;
        // 3. Contrôle de taille.
        match self.taille_abs(&tmp)? {
            Some(t) if t == octets => {}
            autre => {
                let _ = self.supprimer_fichier_abs(&tmp);
                return Err(ErreurEmplacement::simple(format!(
                    "{rel} : taille du temporaire incorrecte ({} au lieu de {octets} octets)",
                    autre
                        .map(|t| t.to_string())
                        .unwrap_or_else(|| "absent".into())
                )));
            }
        }
        // 4. Date posée sur le temporaire (le renommage la conserve).
        let mtime = secondes(meta.mtime);
        let mut date_posee = self.poser_date_abs(&tmp, mtime)?;
        // 5. Version ou mise de côté de l'ancien contenu.
        let mut ancien: Option<(String, String)> = None; // (absolu, relatif)
        let mut version = None;
        if self.taille_abs(&fin)?.is_some() {
            let (cible_abs, cible_rel) = match &options.version {
                Some(v) => {
                    let v_rel = normaliser(v);
                    let v_abs = self.distant(&v_rel)?;
                    let prepare = self
                        .creer_dossiers_abs(parent(&v_abs))
                        .and_then(|_| self.existe_abs(&v_abs));
                    match prepare {
                        Ok(false) => {}
                        Ok(true) => {
                            let _ = self.supprimer_fichier_abs(&tmp);
                            return Err(ErreurEmplacement::simple(format!(
                                "version {v_rel} déjà présente (jamais d'écrasement)"
                            )));
                        }
                        Err(e) => {
                            if !e.fatale {
                                let _ = self.supprimer_fichier_abs(&tmp);
                            }
                            return Err(e);
                        }
                    }
                    version = Some(v_rel.clone());
                    (v_abs, v_rel)
                }
                None => {
                    let m = format!("{fin}{SUFFIXE_MISE_DE_COTE}");
                    if self.taille_abs(&m)?.is_some() {
                        self.supprimer_fichier_abs(&m)?;
                    }
                    (m, format!("{rel}{SUFFIXE_MISE_DE_COTE}"))
                }
            };
            if let Err(e) = self.renommer_abs(&fin, &cible_abs) {
                if !e.fatale {
                    let _ = self.supprimer_fichier_abs(&tmp);
                }
                return Err(e);
            }
            ancien = Some((cible_abs, cible_rel));
        }
        // 6. Renommage final ; en cas d'échec, l'ancien contenu revient.
        if let Err(e) = self.renommer_abs(&tmp, &fin) {
            let _ = self.supprimer_fichier_abs(&tmp);
            if let Some((a_abs, a_rel)) = &ancien {
                if let Err(x) = self.renommer_abs(a_abs, &fin) {
                    return Err(ErreurEmplacement {
                        fatale: e.fatale || x.fatale,
                        message: format!(
                            "{rel} : renommage final impossible ({e}), et l'ancien contenu n'a \
                             pas pu être remis en place : il est dans {a_rel} ({x})"
                        ),
                    });
                }
            }
            return Err(ErreurEmplacement {
                fatale: e.fatale,
                message: format!(
                    "{rel} : renommage final impossible ({e}), ancien contenu conservé"
                ),
            });
        }
        // 7. Suppression de la mise de côté.
        if version.is_none() {
            if let Some((m_abs, m_rel)) = &ancien {
                if let Err(e) = self.supprimer_fichier_abs(m_abs) {
                    if e.fatale {
                        return Err(e);
                    }
                    self.signalements.push(format!(
                        "{} : mise de côté {m_rel} non supprimée : {e}",
                        self.desc()
                    ));
                }
            }
        }
        // 8. Contrôle par relecture à la première pose de l'exécution.
        if date_posee && !self.relue {
            date_posee = self.prouver_dates(&fin, mtime)?;
        }
        self.noter_nature(&rel, false);
        Ok(Ecriture {
            octets,
            version: version.map(PathBuf::from),
            repris_depuis: if depart > 0 { depart } else { premiere },
            reconnexions: self.reconnexions - reco0,
            date_posee,
        })
    }

    fn supprimer(&mut self, chemin: &str, est_dossier: bool) -> Res<Option<PathBuf>> {
        self.refuser_si_simulation("suppression")?;
        let rel = normaliser(chemin);
        let abs = self.distant(&rel)?;
        let c = abs.clone();
        if est_dossier {
            self.avec(&format!("suppression du dossier {rel}"), |f| f.rmdir(&c))?;
            let prefixe = format!("{abs}/");
            self.dossiers
                .retain(|d| d != &abs && !d.starts_with(&prefixe));
        } else {
            self.avec(&format!("suppression de {rel}"), |f| f.rm(&c))?;
        }
        self.oublier(&rel);
        Ok(None)
    }

    fn finaliser(&mut self, journal: &mut Journal) -> std::result::Result<(), String> {
        for m in self.messages.drain(..) {
            journal.avertissement(&m);
        }
        Ok(())
    }

    fn abandonner(&mut self) {}

    fn prendre_avertissements(&mut self) -> Vec<String> {
        std::mem::take(&mut self.signalements)
    }

    fn est_dossier(&self, chemin: &str) -> Option<bool> {
        self.natures.get(&normaliser(chemin)).copied()
    }

    fn capacites(&self) -> Capacites {
        Capacites {
            lecture: true,
            dates_exactes: self.dates_exactes,
            renommage_ecrasant: false,
            reprise: self.p.options.reprise,
            versions_internes: false,
        }
    }

    fn lister_dossier(&mut self, chemin: &str) -> Res<Vec<ElementDistant>> {
        let rel = normaliser(chemin);
        let abs = self.distant(&rel)?;
        let lignes = match self.lignes(&abs) {
            Ok(l) => l,
            Err(e) if e.fatale => return Err(e),
            Err(e) => {
                // Racine absente (550 prouvé par CWD) : liste vide, créée
                // ensuite par creer_dossier(""). Le moteur refuse un côté lu
                // absent avant le scan (`racine_absente`). Tout autre refus
                // reste une erreur.
                if rel.is_empty() && !self.dossier_existe_abs(&abs)? {
                    return Ok(Vec::new());
                }
                return Err(ErreurEmplacement::simple(format!(
                    "dossier « {} » illisible : {}",
                    if rel.is_empty() { &abs } else { &rel },
                    e.message
                )));
            }
        };
        self.dossiers.insert(abs.clone());
        let decalage = self.p.options.decalage_dates_s;
        let mut sortie = Vec::with_capacity(lignes.len());
        for l in lignes {
            if l.nom == "." || l.nom == ".." {
                continue;
            }
            let nom = if self.p.options.traduire_noms {
                noms::traduire(&l.nom)
            } else {
                l.nom.clone()
            };
            let enfant = if rel.is_empty() {
                nom.clone()
            } else {
                format!("{rel}/{nom}")
            };
            match l.nature {
                NatureElement::Dossier => {
                    self.natures.insert(enfant, true);
                    self.dossiers.insert(joindre(&abs, &l.nom));
                }
                NatureElement::Fichier => {
                    self.natures.insert(enfant, false);
                }
                _ => {}
            }
            sortie.push(ElementDistant {
                nom,
                nature: l.nature,
                taille: l.taille,
                mtime: l.mtime.map(|t| t - decalage),
                date_approx: l.date_approx,
                date_au_jour: l.date_au_jour,
            });
        }
        Ok(sortie)
    }

    fn lire_element(&mut self, chemin: &str) -> Res<Option<ElementDistant>> {
        let rel = normaliser(chemin);
        if rel.is_empty() {
            return Ok(None);
        }
        let abs = self.distant(&rel)?;
        // Fichier : SIZE puis MDTM ; sinon (dossier, absent…) : liste du parent.
        let Some(taille) = self.taille_abs(&abs)? else {
            return syncrust_core::emplacement::element_par_liste(self, &rel);
        };
        let mtime = self.lire_date_abs(&abs)?;
        Ok(Some(ElementDistant {
            nom: rel
                .rsplit_once('/')
                .map_or(rel.as_str(), |(_, n)| n)
                .to_string(),
            nature: NatureElement::Fichier,
            taille,
            mtime,
            date_approx: mtime.is_none(),
            date_au_jour: false,
        }))
    }

    fn nom_intransposable(&self, nom: &str) -> Option<(String, String)> {
        (self.p.options.traduire_noms && noms::retraduire(nom).is_none())
            .then(|| (noms::refus(nom), noms::traduire(nom)))
    }

    fn racine_absente(&mut self) -> Res<bool> {
        let racine = self.racine.clone();
        Ok(!self.dossier_existe_abs(&racine)?)
    }

    fn ouvrir_lecture(&mut self, chemin: &str, position: u64) -> Res<Box<dyn Source + '_>> {
        let abs = self.distant(chemin)?;
        let taille = self.taille_abs(&abs)?;
        if taille.is_none() {
            return Err(ErreurEmplacement::simple(format!(
                "{} : fichier introuvable",
                normaliser(chemin)
            )));
        }
        Ok(Box::new(LectureFtp {
            e: self,
            chemin: abs,
            position,
            taille,
            flux: None,
            coupures: 0,
        }))
    }

    fn renommer(&mut self, de: &str, vers: &str) -> Res<()> {
        self.refuser_si_simulation("renommage")?;
        let (de_rel, vers_rel) = (normaliser(de), normaliser(vers));
        let (a, b) = (self.distant(&de_rel)?, self.distant(&vers_rel)?);
        if self.existe_abs(&b)? {
            return Err(ErreurEmplacement::simple(format!(
                "{vers_rel} existe déjà : renommage refusé (jamais d'écrasement)"
            )));
        }
        self.renommer_abs(&a, &b)?;
        let nature = self.natures.get(&de_rel).copied();
        self.oublier(&de_rel);
        if let Some(n) = nature {
            self.natures.insert(vers_rel, n);
        }
        let prefixe = format!("{a}/");
        self.dossiers
            .retain(|d| d != &a && !d.starts_with(&prefixe));
        Ok(())
    }

    fn poser_date(&mut self, chemin: &str, mtime: SystemTime) -> Res<bool> {
        self.refuser_si_simulation("pose de date")?;
        let abs = self.distant(chemin)?;
        let t = secondes(mtime);
        let posee = self.poser_date_abs(&abs, t)?;
        if posee && !self.relue {
            return self.prouver_dates(&abs, t);
        }
        Ok(posee)
    }

    fn taille(&mut self, chemin: &str) -> Res<Option<u64>> {
        let abs = self.distant(chemin)?;
        self.taille_abs(&abs)
    }

    fn restaurer_mises_de_cote(&mut self, chemins: &[String], j: &mut Journal) -> Vec<String> {
        let mut messages = Vec::new();
        if self.sans_ecriture {
            return messages;
        }
        for m in chemins {
            let m = normaliser(m);
            let Some(x) = m.strip_suffix(SUFFIXE_MISE_DE_COTE).map(str::to_string) else {
                continue;
            };
            let (m_abs, x_abs) = match (self.distant(&m), self.distant(&x)) {
                (Ok(a), Ok(b)) => (a, b),
                (Err(e), _) | (_, Err(e)) => {
                    messages.push(e.message);
                    continue;
                }
            };
            let message = match self.existe_abs(&x_abs) {
                Err(e) if e.fatale => {
                    messages.push(e.message);
                    break;
                }
                Ok(true) => match self.supprimer_fichier_abs(&m_abs) {
                    Ok(()) => format!("reste d'une exécution interrompue supprimé : {m}"),
                    Err(e) => format!("reste d'une exécution interrompue non supprimé : {m} ({e})"),
                },
                // Jamais de RNTO vers un X dont l'absence n'est pas prouvée.
                Err(e) => format!("restauration de {x} impossible : absence non vérifiée ({e})"),
                Ok(false) => match self.renommer_abs(&m_abs, &x_abs) {
                    Ok(()) => {
                        self.noter_nature(&x, false);
                        format!("ancien contenu de {x} restauré (exécution interrompue)")
                    }
                    Err(e) => format!("restauration de {x} impossible : {e}"),
                },
            };
            j.avertissement(&message);
            messages.push(message);
        }
        messages
    }
}

/// Lecture d'un fichier distant (`REST` + `RETR`), reprise après coupure à la
/// position atteinte (au plus `essais` fois).
struct LectureFtp<'a> {
    e: &'a mut EmplacementFtp,
    chemin: String,
    position: u64,
    taille: Option<u64>,
    flux: Option<Box<dyn Transfert>>,
    coupures: u32,
}

impl LectureFtp<'_> {
    fn ouvrir(&mut self) -> std::io::Result<()> {
        let (c, pos) = (self.chemin.clone(), self.position);
        let flux = self
            .e
            .avec(&self.chemin, |f| {
                f.resume_transfer(pos as usize)?;
                f.retr_as_stream(&c)
            })
            .map_err(|x| std::io::Error::other(x.message))?;
        self.flux = Some(Box::new(flux));
        Ok(())
    }

    /// Coupure : reconnexion et reprise, ou erreur après `essais`.
    fn coupure(&mut self, detail: String) -> std::io::Result<()> {
        self.flux = None;
        self.e.flux = None;
        self.coupures += 1;
        if !self.e.p.options.reprise || self.coupures > self.e.p.options.essais {
            return Err(std::io::Error::other(format!(
                "{} : téléchargement coupé après {} octet(s) ({})",
                self.chemin,
                self.position,
                self.e.p.masquer(&detail)
            )));
        }
        Ok(())
    }
}

impl Read for LectureFtp<'_> {
    fn read(&mut self, tampon: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if self.flux.is_none() {
                if self.taille.is_some_and(|t| self.position >= t) {
                    return Ok(0);
                }
                self.ouvrir()?;
            }
            let Some(flux) = self.flux.as_mut() else {
                continue;
            };
            match flux.read(tampon) {
                Ok(0) => {
                    let fin = self.flux.take().map(|f| f.terminer());
                    match fin {
                        Some(Err(e)) if est_coupure(&e) => self.coupure(e.to_string())?,
                        Some(Err(e)) => {
                            return Err(std::io::Error::other(self.e.p.masquer(&e.to_string())))
                        }
                        _ => {
                            if self.taille.is_some_and(|t| self.position < t) {
                                self.coupure("fin de données prématurée".into())?;
                            } else {
                                self.e.derniere_activite = Instant::now();
                                return Ok(0);
                            }
                        }
                    }
                }
                Ok(n) => {
                    self.position += n as u64;
                    return Ok(n);
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => self.coupure(e.to_string())?,
            }
        }
    }
}

impl Source for LectureFtp<'_> {
    fn repositionner(&mut self, position: u64) -> std::io::Result<()> {
        if position != self.position || self.flux.is_some() {
            // Fin du transfert en cours (réponse 426 ou 226 lue, erreur ignorée).
            self.flux = None;
            self.position = position;
        }
        Ok(())
    }
}

/// Flux de téléchargement en cours (le type TLS de suppaftp n'est pas nommable).
trait Transfert: Read {
    fn terminer(self: Box<Self>) -> FtpResult<()>;
}

impl<T: suppaftp::TlsStream> Transfert for TransferStream<T> {
    fn terminer(self: Box<Self>) -> FtpResult<()> {
        (*self).finish()
    }
}
