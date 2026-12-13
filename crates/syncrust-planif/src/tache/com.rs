//! `PlanificateurWindows` : Planificateur de tâches de Windows par COM
//! (`ITaskService`, `PLAN_v0.5.md` §5.2 et R2).
//!
//! - Chaque opération s'exécute sur un **fil dédié** initialisé en
//!   multithread (`CoInitializeEx(COINIT_MULTITHREADED)`), qui crée, connecte
//!   et libère le service : aucun objet COM ne passe d'un fil à l'autre, quel
//!   que soit l'appartement du fil appelant.
//! - Le compte de la tâche est celui du principal du XML (`UserId`, un SID),
//!   converti en `DOMAINE\nom` pour `RegisterTask`.
//! - Mode `mot_de_passe` : le mot de passe est copié dans un tampon UTF-16
//!   effacé à la destruction, puis dans un `BSTR` passé directement à
//!   `RegisterTask` ; le `BSTR` est **écrasé puis libéré** juste après. Il
//!   n'apparaît dans aucun message d'erreur.
//! - Le dossier (`\SyncRust`…) est créé au besoin ; un refus d'accès donne un
//!   message clair (P3).

use super::{CompteTache, DonneesSyncRust, EtatTache, Planificateur, TacheLue};
use chrono::{DateTime, Duration, Local, NaiveDate, TimeZone};
use std::mem::ManuallyDrop;
use syncrust_core::{Erreur, Result};
use windows::core::BSTR;
use windows::Win32::Foundation::{VARIANT_FALSE, VARIANT_TRUE};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::TaskScheduler::{
    IRegisteredTask, ITaskFolder, ITaskService, TaskScheduler, TASK_CREATE_OR_UPDATE,
    TASK_ENUM_HIDDEN, TASK_LOGON_INTERACTIVE_TOKEN, TASK_LOGON_PASSWORD, TASK_LOGON_S4U,
    TASK_LOGON_TYPE, TASK_STATE_DISABLED, TASK_STATE_QUEUED, TASK_STATE_READY, TASK_STATE_RUNNING,
};
use windows::Win32::System::Variant::{VariantClear, VARIANT, VT_BSTR, VT_I4};
use zeroize::Zeroizing;

/// `ERROR_FILE_NOT_FOUND` et `ERROR_PATH_NOT_FOUND` en HRESULT.
const INTROUVABLE: [u32; 2] = [0x8007_0002, 0x8007_0003];
/// `E_ACCESSDENIED`.
const ACCES_REFUSE: u32 = 0x8007_0005;
/// `ERROR_ALREADY_EXISTS` en HRESULT.
const EXISTE_DEJA: u32 = 0x8007_00B7;
/// `SCHED_S_TASK_HAS_NOT_RUN` : la tâche n'a jamais été exécutée.
const JAMAIS_EXECUTEE: i32 = 0x0004_1303;

/// Planificateur de tâches de Windows (COM, fil dédié par opération).
#[derive(Debug, Default)]
pub struct PlanificateurWindows {
    _prive: (),
}

fn code(e: &windows::core::Error) -> u32 {
    e.code().0 as u32
}

fn erreur(quoi: &str, e: &windows::core::Error) -> Erreur {
    let c = code(e);
    let detail = if c == ACCES_REFUSE {
        "accès refusé".to_string()
    } else {
        e.message().trim().to_string()
    };
    Erreur::Planification(format!("{quoi} : {detail} (0x{c:08X})"))
}

fn est_introuvable(e: &windows::core::Error) -> bool {
    INTROUVABLE.contains(&code(e))
}

/// `VARIANT` possédé : libéré par `VariantClear` à la destruction. Un
/// `VARIANT` secret voit son `BSTR` écrasé avant la libération.
struct Variante {
    v: VARIANT,
    secret: bool,
}

impl Variante {
    fn vide() -> Self {
        Variante {
            v: VARIANT::default(),
            secret: false,
        }
    }

    fn bstr(b: BSTR, secret: bool) -> Self {
        let mut v = VARIANT::default();
        // SAFETY: `v` est un VARIANT mis à zéro (VT_EMPTY) ; on choisit le
        // membre BSTR de l'union et on pose le type assorti. Le BSTR passe à
        // la propriété du VARIANT, libéré par `VariantClear` dans `Drop`.
        unsafe {
            let interne = &mut *v.Anonymous.Anonymous;
            interne.vt = VT_BSTR;
            interne.Anonymous.bstrVal = ManuallyDrop::new(b);
        }
        Variante { v, secret }
    }

    fn texte(t: &str) -> Self {
        Self::bstr(BSTR::from(t), false)
    }

    /// Mot de passe : le tampon UTF-16 intermédiaire est effacé, le BSTR
    /// l'est à la destruction.
    fn secret(t: &str) -> Self {
        let large: Zeroizing<Vec<u16>> = Zeroizing::new(t.encode_utf16().collect());
        Self::bstr(BSTR::from_wide(&large), true)
    }

    fn entier(i: i32) -> Self {
        let mut v = VARIANT::default();
        // SAFETY: VARIANT mis à zéro ; membre `lVal` et type VT_I4 assortis.
        unsafe {
            let interne = &mut *v.Anonymous.Anonymous;
            interne.vt = VT_I4;
            interne.Anonymous.lVal = i;
        }
        Variante { v, secret: false }
    }
}

impl Drop for Variante {
    fn drop(&mut self) {
        if self.secret {
            // SAFETY: un VARIANT secret est toujours de type VT_BSTR (construit
            // par `secret`) : on lit le membre BSTR, puis on écrase ses
            // `len()` caractères en place (mémoire allouée par
            // SysAllocStringLen, possédée par ce VARIANT, encore valide).
            unsafe {
                let b: &BSTR = &(*self.v.Anonymous.Anonymous).Anonymous.bstrVal;
                let p = b.as_ptr() as *mut u16;
                for i in 0..b.len() {
                    std::ptr::write_volatile(p.add(i), 0);
                }
            }
        }
        // SAFETY: le VARIANT a été initialisé par ce module (VT_EMPTY, VT_I4
        // ou VT_BSTR possédé) : VariantClear libère le BSTR éventuel.
        unsafe {
            let _ = VariantClear(&mut self.v);
        }
    }
}

/// Garde de l'initialisation COM du fil.
struct GardeCom;

impl Drop for GardeCom {
    fn drop(&mut self) {
        // SAFETY: appelé une fois, sur le fil qui a réussi `CoInitializeEx`,
        // après la libération de tous les objets COM de ce fil.
        unsafe { CoUninitialize() };
    }
}

/// Exécute `f` sur un fil neuf avec un `ITaskService` connecté.
fn avec_service<T: Send>(f: impl FnOnce(&ITaskService) -> Result<T> + Send) -> Result<T> {
    std::thread::scope(|s| {
        s.spawn(|| {
            // SAFETY: initialisation COM d'un fil neuf, appariée à
            // CoUninitialize par `GardeCom`.
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if hr.is_err() {
                return Err(Erreur::Planification(format!(
                    "initialisation COM impossible (0x{:08X})",
                    hr.0 as u32
                )));
            }
            let _garde = GardeCom;
            // SAFETY: CLSID du Planificateur de tâches, objet in-process ;
            // l'interface rendue est libérée avant `_garde`.
            let service: ITaskService =
                unsafe { CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER) }
                    .map_err(|e| erreur("Planificateur de tâches indisponible", &e))?;
            let v = Variante::vide();
            // SAFETY: connexion à la machine locale avec le compte courant
            // (VARIANT vides valides le temps de l'appel).
            unsafe { service.Connect(&v.v, &v.v, &v.v, &v.v) }
                .map_err(|e| erreur("connexion au Planificateur de tâches", &e))?;
            f(&service)
        })
        .join()
        .unwrap_or_else(|_| {
            Err(Erreur::Planification(
                "erreur interne pendant l'accès au Planificateur de tâches".into(),
            ))
        })
    })
}

/// `\A\B\c` → (`\A\B`, `c`) ; `\c` → (`\`, `c`).
fn separer(chemin: &str) -> Result<(&str, &str)> {
    let i = chemin
        .rfind('\\')
        .filter(|_| chemin.starts_with('\\') && !chemin.ends_with('\\'))
        .ok_or_else(|| Erreur::Planification(format!("chemin de tâche invalide : « {chemin} »")))?;
    Ok((if i == 0 { "\\" } else { &chemin[..i] }, &chemin[i + 1..]))
}

/// Dossier existant, ou `None`.
fn obtenir_dossier(s: &ITaskService, dossier: &str) -> Result<Option<ITaskFolder>> {
    // SAFETY: appel COM avec un BSTR valide le temps de l'appel.
    match unsafe { s.GetFolder(&BSTR::from(dossier)) } {
        Ok(f) => Ok(Some(f)),
        Err(e) if est_introuvable(&e) => Ok(None),
        Err(e) => Err(erreur(&format!("lecture du dossier « {dossier} »"), &e)),
    }
}

/// Message du refus de création d'un dossier (P3).
fn message_p3(dossier: &str) -> String {
    format!(
        "création du dossier « {dossier} » du Planificateur de tâches refusée : elle demande ici \
         des droits d'administrateur. Lancez une fois cette commande depuis une console \
         « Exécuter en tant qu'administrateur » de votre compte (le dossier sera créé avec un \
         accès pour votre compte), ou rangez les tâches à la racine de la bibliothèque avec \
         [planificateur] dossier = '\\' dans data\\syncrust.toml (noms préfixés « SyncRust - »)"
    )
}

/// Dossier créé au besoin, composant par composant. Un dossier créé donne le
/// contrôle total à SYSTEM, aux administrateurs et à l'utilisateur `sid`.
fn creer_dossiers(s: &ITaskService, dossier: &str, sid: &str) -> Result<ITaskFolder> {
    if let Some(f) = obtenir_dossier(s, dossier)? {
        return Ok(f);
    }
    // SAFETY: le dossier racine existe toujours.
    let mut courant = unsafe { s.GetFolder(&BSTR::from("\\")) }
        .map_err(|e| erreur("lecture du dossier racine", &e))?;
    let mut chemin = String::new();
    for nom in dossier.split('\\').filter(|c| !c.is_empty()) {
        chemin.push('\\');
        chemin.push_str(nom);
        if let Some(f) = obtenir_dossier(s, &chemin)? {
            courant = f;
            continue;
        }
        let sddl = if sid.starts_with("S-") {
            Variante::texte(&format!(
                "D:(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{sid})"
            ))
        } else {
            Variante::vide()
        };
        let nom_b = BSTR::from(nom);
        // SAFETY: appel COM, arguments valides le temps de l'appel.
        let cree = unsafe { courant.CreateFolder(&nom_b, &sddl.v) };
        courant = match cree {
            Ok(f) => f,
            Err(e) if code(&e) == ACCES_REFUSE => {
                return Err(Erreur::Planification(message_p3(&chemin)))
            }
            Err(e) if code(&e) == EXISTE_DEJA => obtenir_dossier(s, &chemin)?
                .ok_or_else(|| erreur(&format!("création du dossier « {chemin} »"), &e))?,
            Err(_) => {
                // Second essai sans descripteur de sécurité.
                let v = Variante::vide();
                // SAFETY: appel COM, arguments valides le temps de l'appel.
                match unsafe { courant.CreateFolder(&nom_b, &v.v) } {
                    Ok(f) => f,
                    Err(e) if code(&e) == ACCES_REFUSE => {
                        return Err(Erreur::Planification(message_p3(&chemin)))
                    }
                    Err(e) => return Err(erreur(&format!("création du dossier « {chemin} »"), &e)),
                }
            }
        };
    }
    Ok(courant)
}

/// Date OLE (jours depuis le 30/12/1899, heure locale) ; `None` pour 0.
fn date_ole(d: f64) -> Option<DateTime<Local>> {
    if !d.is_finite() || d < 1.0 {
        return None;
    }
    let base = NaiveDate::from_ymd_opt(1899, 12, 30)?.and_hms_opt(0, 0, 0)?;
    let n = base + Duration::milliseconds((d * 86_400_000.0).round() as i64);
    Local.from_local_datetime(&n).earliest()
}

fn lue(t: &IRegisteredTask) -> Result<TacheLue> {
    let e = |quoi: &str, x: windows::core::Error| erreur(quoi, &x);
    // SAFETY: lectures de propriétés d'une tâche enregistrée valide.
    let (chemin, xml, etat, derniere, prochaine, resultat) = unsafe {
        (
            t.Path()
                .map_err(|x| e("chemin de la tâche", x))?
                .to_string(),
            t.Xml().map_err(|x| e("XML de la tâche", x))?.to_string(),
            t.State().map_err(|x| e("état de la tâche", x))?,
            t.LastRunTime().unwrap_or(0.0),
            t.NextRunTime().unwrap_or(0.0),
            t.LastTaskResult().ok(),
        )
    };
    let derniere_execution = date_ole(derniere);
    Ok(TacheLue {
        donnees: DonneesSyncRust::depuis_xml(&xml),
        chemin,
        xml,
        etat: match etat {
            TASK_STATE_DISABLED => EtatTache::Desactivee,
            TASK_STATE_QUEUED => EtatTache::EnFile,
            TASK_STATE_READY => EtatTache::Prete,
            TASK_STATE_RUNNING => EtatTache::EnCours,
            _ => EtatTache::Inconnu,
        },
        derniere_execution,
        prochaine_execution: date_ole(prochaine),
        dernier_resultat: resultat
            .filter(|r| *r != JAMAIS_EXECUTEE && derniere_execution.is_some()),
    })
}

fn obtenir_tache(s: &ITaskService, chemin: &str) -> Result<IRegisteredTask> {
    let racine = obtenir_dossier(s, "\\")?
        .ok_or_else(|| Erreur::Planification("dossier racine introuvable".into()))?;
    // SAFETY: appel COM avec un BSTR valide le temps de l'appel.
    unsafe { racine.GetTask(&BSTR::from(chemin)) }.map_err(|e| {
        if est_introuvable(&e) {
            Erreur::Planification(format!("tâche introuvable : {chemin}"))
        } else {
            erreur(&format!("lecture de la tâche « {chemin} »"), &e)
        }
    })
}

/// `UserId` du principal d'un XML de tâche.
fn utilisateur_du_xml(xml: &str) -> Option<String> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let p = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "Principal")?;
    p.children()
        .find(|n| n.is_element() && n.tag_name().name() == "UserId")
        .and_then(|n| n.text())
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

impl PlanificateurWindows {
    /// Vérifie l'accès au service (`CoInitializeEx` + `ITaskService::Connect`).
    pub fn connecter() -> Result<Self> {
        avec_service(|_| Ok(()))?;
        Ok(PlanificateurWindows { _prive: () })
    }
}

impl Planificateur for PlanificateurWindows {
    fn lister(&self, dossier: &str) -> Result<Vec<TacheLue>> {
        avec_service(|s| {
            let Some(f) = obtenir_dossier(s, dossier)? else {
                return Ok(Vec::new());
            };
            // SAFETY: appels COM sur un dossier valide ; index 1 à Count.
            unsafe {
                let c = f
                    .GetTasks(TASK_ENUM_HIDDEN.0)
                    .map_err(|e| erreur("liste des tâches", &e))?;
                let n = c.Count().map_err(|e| erreur("liste des tâches", &e))?;
                let mut v = Vec::new();
                for i in 1..=n {
                    let t = c
                        .get_Item(&Variante::entier(i).v)
                        .map_err(|e| erreur("liste des tâches", &e))?;
                    v.push(lue(&t)?);
                }
                Ok(v)
            }
        })
    }

    fn enregistrer(&self, chemin: &str, xml: &str, compte: &CompteTache) -> Result<TacheLue> {
        let (dossier, nom) = separer(chemin)?;
        avec_service(|s| {
            let sid = utilisateur_du_xml(xml).unwrap_or_default();
            let utilisateur = if sid.starts_with("S-") {
                nom_du_sid(&sid)?
            } else {
                sid.clone()
            };
            let (u, mdp, type_) = match compte {
                CompteTache::Connecte => (
                    Variante::texte(&utilisateur),
                    Variante::vide(),
                    TASK_LOGON_INTERACTIVE_TOKEN,
                ),
                CompteTache::SansMotDePasse => (
                    Variante::texte(&utilisateur),
                    Variante::vide(),
                    TASK_LOGON_S4U,
                ),
                CompteTache::MotDePasse { mot_de_passe } => {
                    if mot_de_passe.is_empty() {
                        return Err(Erreur::Planification("mot de passe Windows vide".into()));
                    }
                    (
                        Variante::texte(&utilisateur),
                        Variante::secret(mot_de_passe),
                        TASK_LOGON_PASSWORD,
                    )
                }
            };
            let f = creer_dossiers(s, dossier, &sid)?;
            let sddl = Variante::vide();
            let type_: TASK_LOGON_TYPE = type_;
            // SAFETY: appel COM ; BSTR et VARIANT valides le temps de l'appel.
            let r = unsafe {
                f.RegisterTask(
                    &BSTR::from(nom),
                    &BSTR::from(xml),
                    TASK_CREATE_OR_UPDATE.0,
                    &u.v,
                    &mdp.v,
                    type_,
                    &sddl.v,
                )
            };
            // Le mot de passe est écrasé et libéré tout de suite.
            drop(mdp);
            let t = r.map_err(|e| {
                if code(&e) == ACCES_REFUSE {
                    Erreur::Planification(format!(
                        "enregistrement de la tâche « {chemin} » refusé (accès refusé) : droits \
                         insuffisants, ou droit « Ouvrir une session en tant que tâche » absent \
                         pour ce compte"
                    ))
                } else {
                    erreur(&format!("enregistrement de la tâche « {chemin} »"), &e)
                }
            })?;
            lue(&t)
        })
    }

    fn supprimer(&self, chemin: &str) -> Result<()> {
        let (dossier, nom) = separer(chemin)?;
        avec_service(|s| {
            let f = obtenir_dossier(s, dossier)?
                .ok_or_else(|| Erreur::Planification(format!("tâche introuvable : {chemin}")))?;
            // SAFETY: appel COM avec un BSTR valide le temps de l'appel.
            unsafe { f.DeleteTask(&BSTR::from(nom), 0) }
                .map_err(|e| erreur(&format!("suppression de la tâche « {chemin} »"), &e))
        })
    }

    fn executer(&self, chemin: &str) -> Result<()> {
        avec_service(|s| {
            let t = obtenir_tache(s, chemin)?;
            let v = Variante::vide();
            // SAFETY: appel COM sur une tâche valide, sans paramètre.
            unsafe { t.Run(&v.v) }
                .map(|_| ())
                .map_err(|e| erreur(&format!("lancement de la tâche « {chemin} »"), &e))
        })
    }

    fn activer(&self, chemin: &str, actif: bool) -> Result<()> {
        avec_service(|s| {
            let t = obtenir_tache(s, chemin)?;
            // SAFETY: appel COM sur une tâche valide.
            unsafe { t.SetEnabled(if actif { VARIANT_TRUE } else { VARIANT_FALSE }) }
                .map_err(|e| erreur(&format!("activation de la tâche « {chemin} »"), &e))
        })
    }

    fn supprimer_dossier_si_vide(&self, dossier: &str) -> Result<()> {
        if dossier == "\\" {
            return Ok(());
        }
        let (parent, nom) = separer(dossier)?;
        avec_service(|s| {
            let Some(f) = obtenir_dossier(s, dossier)? else {
                return Ok(());
            };
            // SAFETY: appels COM sur des dossiers valides.
            unsafe {
                let taches = f
                    .GetTasks(TASK_ENUM_HIDDEN.0)
                    .and_then(|c| c.Count())
                    .map_err(|e| erreur("contenu du dossier", &e))?;
                let dossiers = f
                    .GetFolders(0)
                    .and_then(|c| c.Count())
                    .map_err(|e| erreur("contenu du dossier", &e))?;
                if taches > 0 || dossiers > 0 {
                    return Ok(());
                }
                let p = obtenir_dossier(s, parent)?.ok_or_else(|| {
                    Erreur::Planification(format!("dossier introuvable : {parent}"))
                })?;
                p.DeleteFolder(&BSTR::from(nom), 0)
                    .map_err(|e| erreur(&format!("suppression du dossier « {dossier} »"), &e))
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Compte courant (windows-sys)
// ---------------------------------------------------------------------------

mod compte {
    use syncrust_core::{Erreur, Result};
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSidToSidW,
    };
    use windows_sys::Win32::Security::{
        GetTokenInformation, LookupAccountSidW, TokenUser, PSID, SID_NAME_USE, TOKEN_QUERY,
        TOKEN_USER,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    fn derniere_erreur(quoi: &str) -> Erreur {
        Erreur::Planification(format!("{quoi} : {}", std::io::Error::last_os_error()))
    }

    struct Jeton(HANDLE);
    impl Drop for Jeton {
        fn drop(&mut self) {
            // SAFETY: handle ouvert par OpenProcessToken, fermé une fois.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// Texte d'une chaîne large terminée par un nul.
    ///
    /// # Safety
    /// `p` pointe une chaîne UTF-16 terminée par un nul, ou est nul.
    unsafe fn lire_large(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut n = 0;
        // SAFETY: chaîne terminée par un nul (contrat de la fonction).
        unsafe {
            while *p.add(n) != 0 {
                n += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
        }
    }

    /// SID texte (`S-1-5-21-…`) de l'utilisateur du processus.
    pub fn sid_courant() -> Result<String> {
        let mut h: HANDLE = std::ptr::null_mut();
        // SAFETY: pseudo-handle du processus courant ; `h` reçoit un handle
        // de jeton fermé par `Jeton`.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut h) } == 0 {
            return Err(derniere_erreur("jeton du processus illisible"));
        }
        let jeton = Jeton(h);
        let mut taille = 0u32;
        // SAFETY: premier appel sans tampon, pour connaître la taille.
        unsafe {
            GetTokenInformation(jeton.0, TokenUser, std::ptr::null_mut(), 0, &mut taille);
        }
        if taille == 0 {
            return Err(derniere_erreur("utilisateur du jeton illisible"));
        }
        // Tampon aligné sur 8 octets (TOKEN_USER contient des pointeurs).
        let mut tampon = vec![0u64; (taille as usize).div_ceil(8)];
        // SAFETY: tampon d'au moins `taille` octets, aligné.
        if unsafe {
            GetTokenInformation(
                jeton.0,
                TokenUser,
                tampon.as_mut_ptr().cast(),
                taille,
                &mut taille,
            )
        } == 0
        {
            return Err(derniere_erreur("utilisateur du jeton illisible"));
        }
        // SAFETY: GetTokenInformation(TokenUser) a écrit un TOKEN_USER en tête
        // du tampon ; son SID pointe dans le même tampon, vivant ici.
        let sid = unsafe { (*(tampon.as_ptr() as *const TOKEN_USER)).User.Sid };
        let mut texte: *mut u16 = std::ptr::null_mut();
        // SAFETY: SID valide ; `texte` reçoit une chaîne libérée par LocalFree.
        if unsafe { ConvertSidToStringSidW(sid, &mut texte) } == 0 {
            return Err(derniere_erreur("conversion du SID"));
        }
        // SAFETY: chaîne terminée par un nul allouée par le système, libérée
        // une fois après lecture.
        let s = unsafe {
            let s = lire_large(texte);
            LocalFree(texte.cast());
            s
        };
        Ok(s)
    }

    /// `DOMAINE\nom` du compte d'un SID texte.
    pub fn nom_du_sid(sid: &str) -> Result<String> {
        let large: Vec<u16> = sid.encode_utf16().chain(std::iter::once(0)).collect();
        let mut psid: PSID = std::ptr::null_mut();
        // SAFETY: chaîne terminée par un nul ; `psid` libéré par LocalFree.
        if unsafe { ConvertStringSidToSidW(large.as_ptr(), &mut psid) } == 0 {
            return Err(derniere_erreur("SID de la tâche invalide"));
        }
        let mut nom = [0u16; 257];
        let mut domaine = [0u16; 257];
        let (mut n, mut d) = (nom.len() as u32, domaine.len() as u32);
        let mut usage: SID_NAME_USE = 0;
        // SAFETY: SID valide ; tampons et longueurs cohérents ; `psid` libéré
        // juste après.
        let ok = unsafe {
            let ok = LookupAccountSidW(
                std::ptr::null(),
                psid,
                nom.as_mut_ptr(),
                &mut n,
                domaine.as_mut_ptr(),
                &mut d,
                &mut usage,
            );
            LocalFree(psid);
            ok
        };
        if ok == 0 {
            return Err(derniere_erreur("compte du SID introuvable"));
        }
        let nom = String::from_utf16_lossy(&nom[..n as usize]);
        let domaine = String::from_utf16_lossy(&domaine[..d as usize]);
        Ok(if domaine.is_empty() {
            nom
        } else {
            format!("{domaine}\\{nom}")
        })
    }
}

pub(crate) use compte::nom_du_sid;

/// SID texte de l'utilisateur courant.
pub fn sid_utilisateur_courant() -> Result<String> {
    compte::sid_courant()
}
