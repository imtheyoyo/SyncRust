//! Client FTP et FTPS (lot C) : connexion en clair, TLS explicite (`AUTH TLS`)
//! ou implicite, modes passif et actif, `FEAT`, `MLSD`/`LIST` (+ `MDTM`), pose
//! des dates (`MFMT`, `SITE UTIME`, `MDTM` en écriture), écriture atomique par
//! temporaire et renommage, reprise (`REST`, `APPE`), reconnexion.
//!
//! Lot 0 : module vide (point d'entrée réservé au lot C).
