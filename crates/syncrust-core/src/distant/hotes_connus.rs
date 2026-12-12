//! Fichier des hôtes SFTP connus (`docs/PLAN_v0.4.md` §6.1, décision 2).
//!
//! Emplacement : `data\hotes_connus` à côté de l'exécutable (serveur MCP :
//! `<racine>\data\hotes_connus`), jamais ailleurs (application portable).
//!
//! Format : texte UTF-8, une ligne par hôte :
//!
//! ```text
//! [hote]:port algorithme clé_publique_base64 # SHA256:empreinte AAAA-MM-JJ
//! ```
//!
//! La clé publique COMPLÈTE est conservée (comparaison exacte) ; l'empreinte
//! et la date ne sont qu'informatives (l'empreinte est recalculée à la
//! lecture). Les lignes vides et les commentaires (`#` en tête) sont conservés ;
//! une ligne illisible est conservée telle quelle, avec un avertissement.
//! L'écriture est atomique (temporaire voisin, synchronisation, renommage).
//!
//! [`decider_cle_hote`] est la décision pure appliquée par le client SFTP
//! (lot D) à la clé reçue du serveur.

use crate::erreur::{Erreur, Result};
use crate::profil::PremierContact;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Nom du fichier dans le dossier `data`.
pub const NOM_FICHIER: &str = "hotes_connus";

/// Hôte connu (ou clé reçue d'un serveur, sous la même forme).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoteConnu {
    /// Clé de l'hôte : `[hote]:port` (`CibleDistante::cle_hote`).
    pub hote: String,
    /// Algorithme de la clé (`ssh-ed25519`, `rsa-sha2-512`, `ecdsa-sha2-nistp256`…).
    pub algorithme: String,
    /// Clé publique au format SSH (blob), encodée en base64 standard.
    pub cle: String,
    /// Empreinte `SHA256:base64` (sans `=`), calculée sur le blob de la clé.
    pub empreinte: String,
    /// Date de mémorisation (`AAAA-MM-JJ`), vide si inconnue.
    pub date: String,
}

impl HoteConnu {
    /// Hôte à partir du blob de sa clé publique ; l'empreinte est calculée.
    pub fn depuis_cle(hote: &str, algorithme: &str, blob: &[u8], date: &str) -> HoteConnu {
        HoteConnu {
            hote: hote.to_string(),
            algorithme: algorithme.to_string(),
            cle: base64_encoder(blob, true),
            empreinte: empreinte_sha256(blob),
            date: date.to_string(),
        }
    }

    /// Hôte à partir de sa clé en base64 (refusée si elle n'est pas du base64).
    pub fn nouveau(
        hote: &str,
        algorithme: &str,
        cle_base64: &str,
        date: &str,
    ) -> Result<HoteConnu> {
        let blob = base64_decoder(cle_base64)
            .ok_or_else(|| Erreur::Distant(format!("clé d'hôte de {hote} : base64 invalide")))?;
        if !cle_hote_valide(hote)
            || algorithme.is_empty()
            || algorithme.contains(char::is_whitespace)
        {
            return Err(Erreur::Distant(format!(
                "hôte connu invalide : « {hote} » (attendu : [hote]:port) ou algorithme vide"
            )));
        }
        Ok(HoteConnu::depuis_cle(hote, algorithme, &blob, date))
    }

    /// Même clé (algorithme et blob identiques).
    pub fn meme_cle(&self, autre: &HoteConnu) -> bool {
        self.algorithme == autre.algorithme && self.cle == autre.cle
    }

    /// Ligne du fichier.
    pub fn ligne(&self) -> String {
        let mut l = format!(
            "{} {} {} # {}",
            self.hote, self.algorithme, self.cle, self.empreinte
        );
        if !self.date.is_empty() {
            l.push(' ');
            l.push_str(&self.date);
        }
        l
    }

    /// Analyse une ligne ; `None` si elle est illisible.
    fn analyser(ligne: &str) -> Option<HoteConnu> {
        let (principal, commentaire) = match ligne.split_once('#') {
            Some((p, c)) => (p, c),
            None => (ligne, ""),
        };
        let mut champs = principal.split_whitespace();
        let (hote, algo, cle) = (champs.next()?, champs.next()?, champs.next()?);
        if champs.next().is_some() {
            return None;
        }
        // Date : dernier mot du commentaire s'il a la forme AAAA-MM-JJ.
        let date = commentaire
            .split_whitespace()
            .find(|m| est_date(m))
            .unwrap_or("");
        HoteConnu::nouveau(hote, algo, cle, date).ok()
    }
}

fn est_date(m: &str) -> bool {
    let o = m.as_bytes();
    o.len() == 10
        && o[4] == b'-'
        && o[7] == b'-'
        && o.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

/// `[hote]:port`, port de 1 à 65 535, hôte non vide sans espace.
fn cle_hote_valide(t: &str) -> bool {
    let Some(r) = t.strip_prefix('[') else {
        return false;
    };
    let Some((hote, port)) = r.rsplit_once("]:") else {
        return false;
    };
    !hote.is_empty()
        && !hote.contains(char::is_whitespace)
        && port.chars().all(|c| c.is_ascii_digit())
        && matches!(port.parse::<u32>(), Ok(1..=65_535))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Ligne {
    Hote(HoteConnu),
    /// Ligne vide, commentaire, ou ligne illisible conservée telle quelle.
    Brute(String),
}

/// Contenu du fichier `hotes_connus`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HotesConnus {
    lignes: Vec<Ligne>,
    /// Avertissements de lecture (lignes illisibles conservées).
    pub avertissements: Vec<String>,
}

impl HotesConnus {
    /// Chemin du fichier dans le dossier `data`.
    pub fn chemin(dossier: &Path) -> PathBuf {
        dossier.join(NOM_FICHIER)
    }

    /// Analyse le texte du fichier.
    pub fn analyser(texte: &str) -> HotesConnus {
        let mut h = HotesConnus::default();
        for (n, l) in texte.lines().enumerate() {
            let t = l.trim();
            if t.is_empty() || t.starts_with('#') {
                h.lignes.push(Ligne::Brute(l.to_string()));
                continue;
            }
            match HoteConnu::analyser(t) {
                Some(hote) => h.lignes.push(Ligne::Hote(hote)),
                None => {
                    h.avertissements.push(format!(
                        "{NOM_FICHIER}, ligne {} illisible : conservée telle quelle",
                        n + 1
                    ));
                    h.lignes.push(Ligne::Brute(l.to_string()));
                }
            }
        }
        h
    }

    /// Lit `<dossier>/hotes_connus` ; un fichier absent donne une liste vide.
    pub fn charger(dossier: &Path) -> Result<HotesConnus> {
        let chemin = Self::chemin(dossier);
        match fs::read(&chemin) {
            Ok(octets) => {
                let texte = String::from_utf8(octets).map_err(|_| {
                    Erreur::Distant(format!(
                        "{NOM_FICHIER} n'est pas un texte UTF-8 : {}",
                        chemin.display()
                    ))
                })?;
                Ok(Self::analyser(&texte))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(HotesConnus::default()),
            Err(e) => Err(Erreur::io(&chemin, e)),
        }
    }

    /// Premier hôte enregistré sous cette clé (`[hote]:port`).
    pub fn chercher(&self, cle_hote: &str) -> Option<&HoteConnu> {
        self.hotes().find(|h| h.hote == cle_hote)
    }

    /// Hôtes lisibles, dans l'ordre du fichier.
    pub fn hotes(&self) -> impl Iterator<Item = &HoteConnu> {
        self.lignes.iter().filter_map(|l| match l {
            Ligne::Hote(h) => Some(h),
            Ligne::Brute(_) => None,
        })
    }

    /// Ajoute un hôte en fin de fichier ; les entrées existantes du même hôte
    /// sont retirées (une seule clé par hôte).
    pub fn ajouter(&mut self, h: HoteConnu) {
        self.oublier(&h.hote);
        self.lignes.push(Ligne::Hote(h));
    }

    /// Oublie toutes les entrées de cet hôte ; vrai si au moins une existait.
    pub fn oublier(&mut self, cle_hote: &str) -> bool {
        let avant = self.lignes.len();
        self.lignes
            .retain(|l| !matches!(l, Ligne::Hote(h) if h.hote == cle_hote));
        self.lignes.len() != avant
    }

    /// Texte du fichier (lignes conservées comprises), terminé par un saut de ligne.
    pub fn texte(&self) -> String {
        let mut t = String::new();
        for l in &self.lignes {
            match l {
                Ligne::Hote(h) => t.push_str(&h.ligne()),
                Ligne::Brute(b) => t.push_str(b),
            }
            t.push('\n');
        }
        t
    }

    /// Écrit `<dossier>/hotes_connus` de façon atomique (dossier créé au besoin).
    /// Jamais en simulation ni pour un plan : c'est à l'appelant d'y veiller.
    pub fn enregistrer(&self, dossier: &Path) -> Result<()> {
        fs::create_dir_all(dossier).map_err(|e| Erreur::io(dossier, e))?;
        let chemin = Self::chemin(dossier);
        let tmp = dossier.join(format!("{NOM_FICHIER}.syncrust.tmp"));
        let ecrire = || -> std::io::Result<()> {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(self.texte().as_bytes())?;
            f.sync_all()?;
            drop(f);
            fs::rename(&tmp, &chemin)
        };
        ecrire().map_err(|e| {
            let _ = fs::remove_file(&tmp);
            Erreur::io(&chemin, e)
        })
    }
}

/// Décision sur une clé d'hôte reçue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionCle {
    /// Clé connue ou égale à l'empreinte imposée : rien à écrire.
    Accepter,
    /// Premier contact en exécution réelle : accepter et mémoriser (TOFU).
    AccepterEtMemoriser,
    /// Premier contact en simulation ou pour un plan : accepter pour cette
    /// exécution seulement, sans rien écrire (décision P3).
    AccepterSansMemoriser,
    /// Refus : aucune authentification ne doit être envoyée. Le message cite
    /// les empreintes (publiques), jamais de secret.
    Refuser(String),
}

/// Décision pure sur la clé `recue` d'un serveur (`docs/PLAN_v0.4.md` §6.1) :
///
/// | Situation | Décision |
/// |---|---|
/// | `imposee` présente | égale : accepter (rien n'est mémorisé) ; différente : refus |
/// | hôte connu, même clé | accepter |
/// | hôte connu, clé différente (quel que soit l'algorithme) | refus net |
/// | hôte inconnu, `premier_contact = refuser` | refus |
/// | hôte inconnu, `memoriser`, exécution réelle | accepter et mémoriser |
/// | hôte inconnu, `memoriser`, simulation ou plan | accepter sans mémoriser |
pub fn decider_cle_hote(
    recue: &HoteConnu,
    connue: Option<&HoteConnu>,
    imposee: Option<&str>,
    premier_contact: PremierContact,
    simulation_ou_plan: bool,
) -> DecisionCle {
    let hote = &recue.hote;
    if let Some(imposee) = imposee.filter(|i| !i.trim().is_empty()) {
        return match normaliser_empreinte(imposee) {
            Some(i) if i == recue.empreinte => DecisionCle::Accepter,
            Some(i) => DecisionCle::Refuser(format!(
                "la clé d'hôte de {hote} ne correspond pas à l'empreinte imposée \
                 (cle_hote : {i}, reçue : {})",
                recue.empreinte
            )),
            None => DecisionCle::Refuser(format!(
                "empreinte imposée (cle_hote) de {hote} mal formée : attendu « SHA256:… »"
            )),
        };
    }
    match connue {
        Some(c) if c.meme_cle(recue) => DecisionCle::Accepter,
        Some(c) => DecisionCle::Refuser(format!(
            "LA CLÉ D'HÔTE DE {hote} A CHANGÉ (connue : {} {}, reçue : {} {}) ; si le \
             changement est légitime : `syncrust hote oublier {hote}`",
            c.algorithme, c.empreinte, recue.algorithme, recue.empreinte
        )),
        None => match premier_contact {
            PremierContact::Refuser => DecisionCle::Refuser(format!(
                "hôte inconnu {hote} (premier_contact = refuser, empreinte reçue : {}) ; \
                 vérifiez puis mémorisez avec `syncrust hote verifier <url>`",
                recue.empreinte
            )),
            PremierContact::Memoriser if simulation_ou_plan => DecisionCle::AccepterSansMemoriser,
            PremierContact::Memoriser => DecisionCle::AccepterEtMemoriser,
        },
    }
}

/// Empreinte `SHA256:base64` (sans `=`) d'un blob de clé publique SSH.
pub fn empreinte_sha256(blob: &[u8]) -> String {
    format!("SHA256:{}", base64_encoder(&Sha256::digest(blob), false))
}

/// Normalise une empreinte saisie (`SHA256:…`, préfixe sans casse, `=` final
/// facultatif) ; `None` si elle n'est pas le base64 de 32 octets.
pub fn normaliser_empreinte(texte: &str) -> Option<String> {
    let t = texte.trim();
    let (prefixe, b64) = t.split_at_checked(7)?;
    if !prefixe.eq_ignore_ascii_case("SHA256:") {
        return None;
    }
    let octets = base64_decoder(b64)?;
    (octets.len() == 32).then(|| format!("SHA256:{}", base64_encoder(&octets, false)))
}

/// `cle_hote` du profil bien formée (voir [`normaliser_empreinte`]).
pub fn empreinte_valide(texte: &str) -> bool {
    normaliser_empreinte(texte).is_some()
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Base64 standard (RFC 4648), avec ou sans `=` final.
fn base64_encoder(octets: &[u8], avec_remplissage: bool) -> String {
    let mut s = String::with_capacity(octets.len().div_ceil(3) * 4);
    for bloc in octets.chunks(3) {
        let n = (u32::from(bloc[0]) << 16)
            | (u32::from(*bloc.get(1).unwrap_or(&0)) << 8)
            | u32::from(*bloc.get(2).unwrap_or(&0));
        let utiles = bloc.len() + 1;
        for i in 0..4 {
            if i < utiles {
                s.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else if avec_remplissage {
                s.push('=');
            }
        }
    }
    s
}

/// Décode le base64 standard ; `=` final facultatif. `None` si invalide.
fn base64_decoder(texte: &str) -> Option<Vec<u8>> {
    let t = texte.trim_end_matches('=');
    if texte.len() - t.len() > 2 || t.len() % 4 == 1 || t.is_empty() {
        return None;
    }
    let mut sortie = Vec::with_capacity(t.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0;
    for c in t.bytes() {
        let v = ALPHABET.iter().position(|a| *a == c)? as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            sortie.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    // Les bits restants doivent être nuls (encodage canonique).
    (acc == 0).then_some(sortie)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLE_A: &[u8] =
        b"\x00\x00\x00\x0bssh-ed25519\x00\x00\x00\x20aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const CLE_B: &[u8] =
        b"\x00\x00\x00\x0bssh-ed25519\x00\x00\x00\x20bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn hote(cle: &[u8]) -> HoteConnu {
        HoteConnu::depuis_cle("[nas.local]:22", "ssh-ed25519", cle, "2026-12-11")
    }

    #[test]
    fn base64_aller_retour_et_vecteurs_rfc4648() {
        for (brut, attendu) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64_encoder(brut.as_bytes(), true), attendu);
            if !brut.is_empty() {
                assert_eq!(base64_decoder(attendu).unwrap(), brut.as_bytes());
                assert_eq!(
                    base64_decoder(attendu.trim_end_matches('=')).unwrap(),
                    brut.as_bytes()
                );
            }
        }
        assert!(base64_decoder("Zm9v!").is_none());
        assert!(base64_decoder("Z").is_none());
        assert!(base64_decoder("Zh==").is_none(), "bits non nuls");
        assert!(base64_decoder("Zg===").is_none());
    }

    #[test]
    fn empreinte_comme_ssh_keygen() {
        // SHA-256 de la chaîne vide, en base64 sans remplissage.
        assert_eq!(
            empreinte_sha256(b""),
            "SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU"
        );
        let e = empreinte_sha256(b"");
        assert!(empreinte_valide(&e));
        assert!(empreinte_valide(&format!("{e}=")));
        assert!(empreinte_valide(&e.replace("SHA256", "sha256")));
        assert_eq!(normaliser_empreinte(&format!(" {e}= ")).unwrap(), e);
        assert!(!empreinte_valide("SHA256:abc"));
        assert!(!empreinte_valide(
            "MD5:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU"
        ));
        assert!(!empreinte_valide(
            "47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU"
        ));
        assert!(!empreinte_valide(""));
    }

    #[test]
    fn ligne_et_aller_retour() {
        let h = hote(CLE_A);
        let l = h.ligne();
        assert!(l.starts_with("[nas.local]:22 ssh-ed25519 "));
        assert!(l.ends_with(&format!("# {} 2026-12-11", h.empreinte)));
        let relu = HotesConnus::analyser(&l);
        assert!(relu.avertissements.is_empty());
        assert_eq!(relu.chercher("[nas.local]:22"), Some(&h));
        assert_eq!(relu.texte(), format!("{l}\n"));
        // Empreinte du commentaire fausse : recalculée depuis la clé.
        let fausse = format!("{} {} {} # SHA256:faux", h.hote, h.algorithme, h.cle);
        let relu = HotesConnus::analyser(&fausse);
        assert_eq!(
            relu.chercher("[nas.local]:22").unwrap().empreinte,
            h.empreinte
        );
    }

    #[test]
    fn lignes_illisibles_et_commentaires_conserves() {
        let h = hote(CLE_A);
        let texte = format!(
            "# mes hôtes\n\n{}\nn'importe quoi\n[x]:99999 ssh-ed25519 AAAA\n[y]:22 ssh-ed25519 pas-du-base64!\n",
            h.ligne()
        );
        let mut c = HotesConnus::analyser(&texte);
        assert_eq!(c.avertissements.len(), 3, "{:?}", c.avertissements);
        assert!(c.avertissements[0].contains("ligne 4"));
        assert_eq!(c.hotes().count(), 1);
        assert_eq!(c.texte(), texte, "tout est conservé à l'identique");
        c.ajouter(HoteConnu::depuis_cle(
            "[autre]:2222",
            "ssh-ed25519",
            CLE_B,
            "",
        ));
        let t = c.texte();
        assert!(t.contains("n'importe quoi\n") && t.contains("# mes hôtes\n"));
        assert!(t.contains("\n[autre]:2222 ssh-ed25519 "), "{t}");
    }

    #[test]
    fn ajouter_remplace_et_oublier() {
        let mut c = HotesConnus::default();
        c.ajouter(hote(CLE_A));
        c.ajouter(HoteConnu::depuis_cle("[b]:22", "ssh-ed25519", CLE_A, ""));
        c.ajouter(hote(CLE_B));
        assert_eq!(c.hotes().count(), 2);
        assert!(c.chercher("[nas.local]:22").unwrap().meme_cle(&hote(CLE_B)));
        assert!(c.oublier("[nas.local]:22"));
        assert!(!c.oublier("[nas.local]:22"));
        assert!(c.chercher("[nas.local]:22").is_none());
        assert!(c.chercher("[b]:22").is_some());
    }

    #[test]
    fn enregistrement_atomique_et_relecture() {
        let d = tempfile::tempdir().unwrap();
        let data = d.path().join("data");
        assert_eq!(HotesConnus::charger(&data).unwrap(), HotesConnus::default());
        let mut c = HotesConnus::default();
        c.ajouter(hote(CLE_A));
        c.enregistrer(&data).unwrap();
        let noms: Vec<_> = fs::read_dir(&data)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(
            noms,
            vec![NOM_FICHIER.to_string()],
            "aucun temporaire restant"
        );
        let relu = HotesConnus::charger(&data).unwrap();
        assert_eq!(relu.chercher("[nas.local]:22"), Some(&hote(CLE_A)));
        // Remplacement d'un fichier existant.
        c.ajouter(hote(CLE_B));
        c.enregistrer(&data).unwrap();
        let relu = HotesConnus::charger(&data).unwrap();
        assert!(relu
            .chercher("[nas.local]:22")
            .unwrap()
            .meme_cle(&hote(CLE_B)));
    }

    #[test]
    fn echec_d_ecriture_laisse_l_ancien_fichier() {
        let d = tempfile::tempdir().unwrap();
        let mut c = HotesConnus::default();
        c.ajouter(hote(CLE_A));
        c.enregistrer(d.path()).unwrap();
        let avant = fs::read(HotesConnus::chemin(d.path())).unwrap();
        // Le temporaire ne peut pas être créé : c'est un dossier.
        fs::create_dir(d.path().join("hotes_connus.syncrust.tmp")).unwrap();
        c.ajouter(hote(CLE_B));
        assert!(c.enregistrer(d.path()).is_err());
        assert_eq!(fs::read(HotesConnus::chemin(d.path())).unwrap(), avant);
    }

    #[test]
    fn fichier_non_utf8_refuse() {
        let d = tempfile::tempdir().unwrap();
        fs::write(HotesConnus::chemin(d.path()), b"\xff\xfe").unwrap();
        assert!(HotesConnus::charger(d.path()).is_err());
    }

    #[test]
    fn nouveau_valide_les_champs() {
        let h = hote(CLE_A);
        assert_eq!(
            HoteConnu::nouveau(&h.hote, &h.algorithme, &h.cle, &h.date).unwrap(),
            h
        );
        assert!(HoteConnu::nouveau("nas:22", "ssh-ed25519", &h.cle, "").is_err());
        assert!(HoteConnu::nouveau("[nas]:0", "ssh-ed25519", &h.cle, "").is_err());
        assert!(HoteConnu::nouveau("[nas]:22", "", &h.cle, "").is_err());
        assert!(HoteConnu::nouveau("[nas]:22", "ssh-ed25519", "!!", "").is_err());
        assert!(HoteConnu::nouveau("[::1]:22", "ssh-ed25519", &h.cle, "").is_ok());
    }

    #[test]
    fn decisions_du_tableau() {
        use DecisionCle::*;
        use PremierContact::Memoriser;
        const REFUSER: PremierContact = PremierContact::Refuser;
        let a = hote(CLE_A);
        let b = hote(CLE_B);
        let rsa = HoteConnu::depuis_cle("[nas.local]:22", "rsa-sha2-512", CLE_A, "");
        // Empreinte imposée.
        assert_eq!(
            decider_cle_hote(&a, None, Some(&a.empreinte), Memoriser, false),
            Accepter
        );
        assert_eq!(
            decider_cle_hote(&a, None, Some(&a.empreinte), REFUSER, true),
            Accepter
        );
        assert_eq!(
            decider_cle_hote(&a, Some(&b), Some(&a.empreinte), Memoriser, false),
            Accepter,
            "l'empreinte imposée prime, rien n'est mémorisé"
        );
        let r = decider_cle_hote(&a, Some(&a), Some(&b.empreinte), Memoriser, false);
        assert!(
            matches!(&r, Refuser(m) if m.contains("empreinte imposée") && m.contains(&a.empreinte)),
            "{r:?}"
        );
        assert!(matches!(
            decider_cle_hote(&a, None, Some("SHA256:x"), Memoriser, false),
            Refuser(_)
        ));
        // Hôte connu.
        assert_eq!(
            decider_cle_hote(&a, Some(&a), None, Memoriser, false),
            Accepter
        );
        assert_eq!(
            decider_cle_hote(&a, Some(&a), None, REFUSER, true),
            Accepter
        );
        for (simu, contact) in [
            (false, Memoriser),
            (true, Memoriser),
            (false, REFUSER),
            (true, REFUSER),
        ] {
            let r = decider_cle_hote(&b, Some(&a), None, contact, simu);
            assert!(
                matches!(&r, Refuser(m) if m.contains("A CHANGÉ") && m.contains(&a.empreinte)
                    && m.contains(&b.empreinte) && m.contains("syncrust hote oublier [nas.local]:22")),
                "{r:?}"
            );
            // Autre algorithme : refus aussi.
            assert!(matches!(
                decider_cle_hote(&rsa, Some(&a), None, contact, simu),
                Refuser(_)
            ));
        }
        // Hôte inconnu.
        assert_eq!(
            decider_cle_hote(&a, None, None, Memoriser, false),
            AccepterEtMemoriser
        );
        assert_eq!(
            decider_cle_hote(&a, None, None, Memoriser, true),
            AccepterSansMemoriser
        );
        for simu in [false, true] {
            let r = decider_cle_hote(&a, None, None, REFUSER, simu);
            assert!(
                matches!(&r, Refuser(m) if m.contains("hôte inconnu") && m.contains("syncrust hote verifier")),
                "{r:?}"
            );
        }
        // Empreinte imposée vide : ignorée.
        assert_eq!(
            decider_cle_hote(&a, None, Some(" "), Memoriser, false),
            AccepterEtMemoriser
        );
    }
}
