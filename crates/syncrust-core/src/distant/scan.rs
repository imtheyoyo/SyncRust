//! Scan d'un emplacement distant (lot A, `docs/PLAN_v0.4.md` §6.5 et §9).
//!
//! [`parcourir_arborescence`] parcourt un emplacement par
//! [`Emplacement::lister_dossier`] et applique les règles du scan disque :
//! filtres, tailles, noms réservés (`$SRV$`, `*.syncrust.tmp`, mises de côté
//! `*.ancien.syncrust.tmp` inscrites dans `ResultatScan::mises_de_cote`),
//! liens toujours ignorés (`ResultatScan::liens_ignores`), noms invalides et
//! collisions de casse écartés (parent marqué `contient_ecartes`), traduction
//! des noms interdits sous Windows (`distant.*.traduire_noms`).
//!
//! Lot 0 : corps provisoire (erreur « non implémenté »). Le lot A peut
//! ajuster la signature : ses seuls appelants sont les implémentations de
//! [`Emplacement::lister`] des emplacements distants.

use crate::emplacement::Emplacement;
use crate::erreur::{Erreur, Result};
use crate::filtre::Filtre;
use crate::scan::ResultatScan;

/// Parcourt `e` depuis sa racine (une racine absente donne un résultat vide).
pub fn parcourir_arborescence(e: &mut dyn Emplacement, filtre: &Filtre) -> Result<ResultatScan> {
    let _ = filtre;
    Err(Erreur::Distant(format!(
        "scan de {} : non implémenté (lot A)",
        e.description()
    )))
}
