//! Toasts Windows (`docs/PLAN_v0.5.md` §6.2).
//!
//! Le XML `ToastGeneric` est produit par une fonction pure ([`xml_toast`]),
//! entièrement échappée. Aucune action, donc aucun activateur COM.
//! L'affichage (`ToastNotificationManager::CreateToastNotifierWithId`, puis
//! `Show`) n'est tenté que dans une session interactive et si l'AUMID est
//! inscrit (lecture seule du registre, voir [`crate::aumid`]).

use crate::gabarit::{echapper, libelle_resultat, Echappement};
use syncrust_core::FinExecution;

/// Message quand l'AUMID n'est pas inscrit.
pub const NON_INSCRIT: &str =
    "toast non affiché : identifiant non inscrit (syncrust notifications enregistrer)";
/// Message hors session interactive (tâche S4U, session 0).
pub const NON_INTERACTIF: &str = "toast non affiché : session non interactive";

/// XML du toast d'une fin d'exécution (pur).
pub fn xml_toast(fin: &FinExecution<'_>) -> String {
    let h = |v: &str| echapper(v, Echappement::Html);
    let r = fin.rapport;
    let titre = format!("SyncRust : {}", fin.profil.nom);
    let resultat = format!("{} (code {})", libelle_resultat(fin.code), fin.code);
    let compteurs = format!(
        "{} copie(s), {} suppression(s), {} erreur(s), {} conflit(s)",
        r.copies,
        r.suppressions,
        r.erreurs.len(),
        r.conflits.len()
    );
    let attribution = if fin.simulation {
        "<text placement=\"attribution\">Simulation</text>"
    } else {
        ""
    };
    format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text>\
         <text>{}</text>{attribution}</binding></visual></toast>",
        h(&titre),
        h(&resultat),
        h(&compteurs)
    )
}

/// XML d'un toast simple (titre, lignes ; pur, échappé) : avis de la veille.
pub fn xml_simple(titre: &str, lignes: &[&str]) -> String {
    let mut x = String::from("<toast><visual><binding template=\"ToastGeneric\">");
    for t in std::iter::once(&titre).chain(lignes) {
        x.push_str("<text>");
        x.push_str(&echapper(t, Echappement::Html));
        x.push_str("</text>");
    }
    x.push_str("</binding></visual></toast>");
    x
}

/// Affiche le toast : `(réussi, message)`.
pub fn afficher(aumid: &str, xml: &str) -> (bool, String) {
    if !imp::session_interactive() {
        return (false, NON_INTERACTIF.to_string());
    }
    match crate::aumid::est_enregistre(aumid) {
        Ok(true) => {}
        Ok(false) => return (false, NON_INSCRIT.to_string()),
        Err(e) => return (false, format!("toast non affiché : {e}")),
    }
    match imp::montrer(aumid, xml) {
        Ok(()) => (true, "affiché".to_string()),
        Err(e) => (false, format!("toast non affiché : {e}")),
    }
}

#[cfg(windows)]
mod imp {
    use windows::core::HSTRING;
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;

    /// Vrai hors de la session 0 (services, tâches S4U).
    pub fn session_interactive() -> bool {
        let mut session = 0u32;
        // SAFETY: GetCurrentProcessId n'a pas de précondition ; `session` est
        // un u32 valide pendant l'appel.
        let ok = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) };
        ok != 0 && session != 0
    }

    pub fn montrer(aumid: &str, xml: &str) -> Result<(), String> {
        let doc = XmlDocument::new().map_err(|e| format!("XML ({})", e.code()))?;
        doc.LoadXml(&HSTRING::from(xml))
            .map_err(|e| format!("XML refusé ({})", e.code()))?;
        let toast = ToastNotification::CreateToastNotification(&doc)
            .map_err(|e| format!("création ({})", e.code()))?;
        let notificateur =
            ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(aumid))
                .map_err(|e| format!("identifiant refusé ({})", e.code()))?;
        notificateur
            .Show(&toast)
            .map_err(|e| format!("affichage refusé ({})", e.code()))
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn session_interactive() -> bool {
        true
    }

    pub fn montrer(_aumid: &str, _xml: &str) -> Result<(), String> {
        Err("toasts disponibles sous Windows seulement".to_string())
    }
}
