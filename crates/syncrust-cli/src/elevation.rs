//! Relance élevée de la CLI (UAC).
//!
//! Lot 0 : BOUCHON. Le lot B écrit la relance (`ShellExecuteExW` avec le verbe
//! `runas`, attente du processus, `GetExitCodeProcess`). Elle n'est tentée que
//! dans une console interactive et sans `--sans-elevation`.

/// Relance la commande courante avec les mêmes arguments dans un processus
/// élevé (en ajoutant `--sans-elevation` pour éviter toute boucle), attend sa
/// fin et renvoie son code de retour. Bouchon : erreur claire.
pub fn relancer_elevee() -> Result<i32, String> {
    Err(
        "la relance en administrateur n'est pas encore disponible dans cette version : \
         lancez SyncRust depuis une console administrateur"
            .to_string(),
    )
}
