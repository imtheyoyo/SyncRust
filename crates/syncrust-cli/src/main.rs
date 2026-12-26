//! Binaire console de SyncRust (`syncrust.exe`).

fn main() -> std::process::ExitCode {
    syncrust_cli::principal(syncrust_cli::Binaire::Console)
}
