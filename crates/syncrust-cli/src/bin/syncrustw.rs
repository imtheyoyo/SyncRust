//! Binaire sans console de SyncRust (`syncrustw.exe`, v0.5, P2) : lancé par
//! le Planificateur de tâches et par la veille, il n'ouvre aucune fenêtre de
//! console. Mêmes commandes que `syncrust.exe`.

// Sous-système Windows : aucune console n'est créée (attribut sans effet
// hors Windows).
#![windows_subsystem = "windows"]

fn main() -> std::process::ExitCode {
    syncrust_cli::principal(syncrust_cli::Binaire::SansConsole)
}
