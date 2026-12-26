//! Faux Planificateur de tâches en mémoire : tests Linux, CI de la logique,
//! serveur MCP hors Windows. Il garde le XML tel quel (le vrai le reformate),
//! tient `Enabled` à jour dans le XML et note les exécutions demandées.

use super::{CompteTache, DonneesSyncRust, EtatTache, Planificateur, TacheLue};
use chrono::{DateTime, Local};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use syncrust_core::{Erreur, Result};

#[derive(Debug, Clone)]
struct Tache {
    xml: String,
    compte: &'static str,
    derniere_execution: Option<DateTime<Local>>,
    prochaine_execution: Option<DateTime<Local>>,
    dernier_resultat: Option<i32>,
}

#[derive(Debug, Default)]
struct Etat {
    taches: BTreeMap<String, Tache>,
    dossiers: BTreeSet<String>,
    executions: Vec<String>,
}

/// Planificateur en mémoire.
#[derive(Debug, Default)]
pub struct PlanificateurMemoire {
    etat: Mutex<Etat>,
}

/// Dossier parent d'un chemin de tâche (`\A\B` → `\A` ; `\B` → `\`).
fn parent(chemin: &str) -> &str {
    match chemin.rfind('\\') {
        Some(0) => "\\",
        Some(i) => &chemin[..i],
        None => "\\",
    }
}

fn valider(chemin: &str) -> Result<()> {
    if !chemin.starts_with('\\') || chemin.ends_with('\\') || chemin.contains("\\\\") {
        return Err(Erreur::Planification(format!(
            "chemin de tâche invalide : « {chemin} »"
        )));
    }
    Ok(())
}

/// Valeur de `<Enabled>` dans `<Settings>` (vrai par défaut, comme le schéma).
fn active(xml: &str) -> bool {
    roxmltree::Document::parse(xml)
        .ok()
        .and_then(|d| {
            let settings = d
                .descendants()
                .find(|n| n.is_element() && n.tag_name().name() == "Settings")?;
            settings
                .children()
                .find(|n| n.is_element() && n.tag_name().name() == "Enabled")
                .and_then(|n| n.text().map(|t| t.trim() == "true"))
        })
        .unwrap_or(true)
}

/// Pose `<Enabled>` dans `<Settings>` (remplacé, ou ajouté en tête) ; les
/// `<Enabled>` des déclencheurs ne sont pas touchés.
fn poser_enabled(xml: &str, actif: bool) -> String {
    let valeur = format!("<Enabled>{actif}</Enabled>");
    let (Some(i), Some(f)) = (xml.find("<Settings>"), xml.find("</Settings>")) else {
        return xml.to_string();
    };
    let debut = i + "<Settings>".len();
    if f < debut {
        return xml.to_string();
    }
    let mut settings = xml[debut..f].to_string();
    let mut remplace = false;
    for ancien in ["<Enabled>true</Enabled>", "<Enabled>false</Enabled>"] {
        if settings.contains(ancien) {
            settings = settings.replacen(ancien, &valeur, 1);
            remplace = true;
            break;
        }
    }
    if !remplace {
        settings.insert_str(0, &valeur);
    }
    format!("{}{settings}{}", &xml[..debut], &xml[f..])
}

impl PlanificateurMemoire {
    pub fn nouveau() -> Self {
        Self::default()
    }

    fn verrou(&self) -> std::sync::MutexGuard<'_, Etat> {
        self.etat.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lue(chemin: &str, t: &Tache) -> TacheLue {
        TacheLue {
            chemin: chemin.to_string(),
            xml: t.xml.clone(),
            etat: if active(&t.xml) {
                EtatTache::Prete
            } else {
                EtatTache::Desactivee
            },
            derniere_execution: t.derniere_execution,
            prochaine_execution: t.prochaine_execution,
            dernier_resultat: t.dernier_resultat,
            donnees: DonneesSyncRust::depuis_xml(&t.xml),
        }
    }

    /// Chemins des tâches dont l'exécution a été demandée, dans l'ordre.
    pub fn executions(&self) -> Vec<String> {
        self.verrou().executions.clone()
    }

    /// Compte d'enregistrement (`connecte`, `mot_de_passe`,
    /// `sans_mot_de_passe`) ; le mot de passe n'est jamais gardé.
    pub fn compte(&self, chemin: &str) -> Option<&'static str> {
        self.verrou().taches.get(chemin).map(|t| t.compte)
    }

    /// Dossiers existants.
    pub fn dossiers(&self) -> Vec<String> {
        self.verrou().dossiers.iter().cloned().collect()
    }

    /// Simule le résultat d'une exécution (tests).
    pub fn definir_resultat(&self, chemin: &str, code: i32, quand: DateTime<Local>) -> Result<()> {
        let mut e = self.verrou();
        let t = e.taches.get_mut(chemin).ok_or_else(|| absente(chemin))?;
        t.dernier_resultat = Some(code);
        t.derniere_execution = Some(quand);
        Ok(())
    }

    /// Fixe la prochaine exécution annoncée (tests).
    pub fn definir_prochaine(&self, chemin: &str, quand: Option<DateTime<Local>>) -> Result<()> {
        let mut e = self.verrou();
        e.taches
            .get_mut(chemin)
            .ok_or_else(|| absente(chemin))?
            .prochaine_execution = quand;
        Ok(())
    }

    /// Remplace le XML d'une tâche comme le ferait l'utilisateur dans
    /// l'interface du Planificateur (tests du diagnostic `modifiee`).
    pub fn modifier_xml(&self, chemin: &str, xml: &str) -> Result<()> {
        let mut e = self.verrou();
        e.taches.get_mut(chemin).ok_or_else(|| absente(chemin))?.xml = xml.to_string();
        Ok(())
    }
}

fn absente(chemin: &str) -> Erreur {
    Erreur::Planification(format!("tâche introuvable : {chemin}"))
}

impl Planificateur for PlanificateurMemoire {
    fn lister(&self, dossier: &str) -> Result<Vec<TacheLue>> {
        let e = self.verrou();
        Ok(e.taches
            .iter()
            .filter(|(c, _)| parent(c).eq_ignore_ascii_case(dossier))
            .map(|(c, t)| Self::lue(c, t))
            .collect())
    }

    fn enregistrer(&self, chemin: &str, xml: &str, compte: &CompteTache) -> Result<TacheLue> {
        valider(chemin)?;
        if roxmltree::Document::parse(xml).is_err() {
            return Err(Erreur::Planification(format!(
                "XML de tâche illisible pour {chemin}"
            )));
        }
        let compte = match compte {
            CompteTache::Connecte => "connecte",
            CompteTache::MotDePasse { mot_de_passe } => {
                if mot_de_passe.is_empty() {
                    return Err(Erreur::Planification("mot de passe Windows vide".into()));
                }
                "mot_de_passe"
            }
            CompteTache::SansMotDePasse => "sans_mot_de_passe",
        };
        let mut e = self.verrou();
        let mut d = parent(chemin);
        while d != "\\" {
            e.dossiers.insert(d.to_string());
            d = parent(d);
        }
        let precedente = e.taches.get(chemin).cloned();
        let t = Tache {
            xml: xml.to_string(),
            compte,
            derniere_execution: precedente.as_ref().and_then(|p| p.derniere_execution),
            prochaine_execution: None,
            dernier_resultat: precedente.and_then(|p| p.dernier_resultat),
        };
        let lue = Self::lue(chemin, &t);
        e.taches.insert(chemin.to_string(), t);
        Ok(lue)
    }

    fn supprimer(&self, chemin: &str) -> Result<()> {
        self.verrou()
            .taches
            .remove(chemin)
            .map(|_| ())
            .ok_or_else(|| absente(chemin))
    }

    fn executer(&self, chemin: &str) -> Result<()> {
        let mut e = self.verrou();
        let t = e.taches.get_mut(chemin).ok_or_else(|| absente(chemin))?;
        if !active(&t.xml) {
            return Err(Erreur::Planification(format!(
                "tâche désactivée : {chemin}"
            )));
        }
        t.derniere_execution = Some(Local::now());
        e.executions.push(chemin.to_string());
        Ok(())
    }

    fn activer(&self, chemin: &str, actif: bool) -> Result<()> {
        let mut e = self.verrou();
        let t = e.taches.get_mut(chemin).ok_or_else(|| absente(chemin))?;
        t.xml = poser_enabled(&t.xml, actif);
        Ok(())
    }

    fn supprimer_dossier_si_vide(&self, dossier: &str) -> Result<()> {
        let mut e = self.verrou();
        let occupe = e.taches.keys().any(|c| {
            c.len() > dossier.len()
                && c[..dossier.len()].eq_ignore_ascii_case(dossier)
                && c.as_bytes()[dossier.len()] == b'\\'
        }) || e
            .dossiers
            .iter()
            .any(|d| d.len() > dossier.len() && parent(d).eq_ignore_ascii_case(dossier));
        if !occupe {
            e.dossiers.remove(dossier);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroize::Zeroizing;

    const XML: &str = r#"<Task version="1.3"><Settings><Enabled>true</Enabled></Settings><Data>{"syncrust":1,"id":"abc","exe":"x"}</Data></Task>"#;

    #[test]
    fn cycle_complet() {
        let p = PlanificateurMemoire::nouveau();
        let t = p
            .enregistrer(r"\SyncRust\Tests\p1 (abc)", XML, &CompteTache::Connecte)
            .unwrap();
        assert_eq!(t.etat, EtatTache::Prete);
        assert_eq!(t.donnees.unwrap().id.as_deref(), Some("abc"));
        assert_eq!(p.dossiers(), vec![r"\SyncRust", r"\SyncRust\Tests"]);
        assert_eq!(p.lister(r"\SyncRust\Tests").unwrap().len(), 1);
        assert!(p.lister(r"\SyncRust").unwrap().is_empty(), "non récursif");
        p.executer(r"\SyncRust\Tests\p1 (abc)").unwrap();
        assert_eq!(p.executions(), vec![r"\SyncRust\Tests\p1 (abc)"]);
        p.activer(r"\SyncRust\Tests\p1 (abc)", false).unwrap();
        let t = &p.lister(r"\SyncRust\Tests").unwrap()[0];
        assert_eq!(t.etat, EtatTache::Desactivee);
        assert!(t.xml.contains("<Enabled>false</Enabled>"));
        assert!(p.executer(r"\SyncRust\Tests\p1 (abc)").is_err());
        p.supprimer_dossier_si_vide(r"\SyncRust\Tests").unwrap();
        assert_eq!(p.dossiers().len(), 2, "dossier non vide gardé");
        p.supprimer(r"\SyncRust\Tests\p1 (abc)").unwrap();
        p.supprimer_dossier_si_vide(r"\SyncRust\Tests").unwrap();
        p.supprimer_dossier_si_vide(r"\SyncRust").unwrap();
        assert!(p.dossiers().is_empty());
        assert!(p.supprimer(r"\SyncRust\Tests\p1 (abc)").is_err());
    }

    #[test]
    fn comptes_et_refus() {
        let p = PlanificateurMemoire::nouveau();
        let c = CompteTache::MotDePasse {
            mot_de_passe: Zeroizing::new("x".into()),
        };
        p.enregistrer(r"\S\a", XML, &c).unwrap();
        assert_eq!(p.compte(r"\S\a"), Some("mot_de_passe"));
        assert!(p
            .enregistrer("sans-barre", XML, &CompteTache::Connecte)
            .is_err());
        assert!(p
            .enregistrer(r"\S\b", "<pas", &CompteTache::Connecte)
            .is_err());
        let vide = CompteTache::MotDePasse {
            mot_de_passe: Zeroizing::new(String::new()),
        };
        assert!(p.enregistrer(r"\S\c", XML, &vide).is_err());
        // Étrangère : pas de <Data>.
        let t = p
            .enregistrer(r"\S\d", "<Task/>", &CompteTache::SansMotDePasse)
            .unwrap();
        assert!(t.donnees.is_none());
        assert_eq!(
            poser_enabled("<Task><Settings></Settings></Task>", false),
            "<Task><Settings><Enabled>false</Enabled></Settings></Task>"
        );
        // Le <Enabled> d'un déclencheur n'est pas celui de la tâche.
        let x = "<Task><Triggers><TimeTrigger><Enabled>true</Enabled></TimeTrigger></Triggers>\
                 <Settings><Enabled>true</Enabled></Settings></Task>";
        let y = poser_enabled(x, false);
        assert!(y.contains("<TimeTrigger><Enabled>true</Enabled>") && !active(&y));
        assert!(active(x));
    }
}
