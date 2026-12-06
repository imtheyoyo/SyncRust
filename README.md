# SyncRust

Programme de sauvegarde et de synchronisation de fichiers écrit en Rust, pour Windows 11 x64.
Application **portable** : tout (profils, journaux, thèmes, langues) vit dans le dossier `data\` à côté de l'exécutable.

## État

Version **0.2** — moteur complet :
- profils au format TOML (un profil v0.1 reste lisible) ;
- comparaison taille + date (tolérance 2 s et ±3600 s), comparaison du contenu en option ;
- modes **sauvegarde**, **miroir** et **synchronisation** (base d'état, propagation des suppressions, résolution des conflits) ;
- décisions paramétrables (plus récent, plus grand, délai avant suppression…) ;
- filtres DOS (jokers) ou expressions régulières, inclusions/exclusions, taille min/max ;
- variables `%NOM%` (environnement, profil, dates, heure, `%AUTOINC%`) ;
- attributs Windows (temporaires, système, dossiers cachés), protection des fichiers en lecture seule ;
- garde-fous (suppressions, remplacements, copies, nombre d'erreurs) appliqués avant toute écriture ;
- vérification après copie, versions des fichiers remplacés ou supprimés dans un dossier caché `$SRV$` ;
- programmes avant/après ;
- simulation, journal texte en heure locale ; ligne de commande `syncrust` ; serveur MCP de test.

Le format complet du profil est décrit dans [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Utilisation (CLI)

```
syncrust run  <profil.toml> [--simulation]
syncrust plan <profil.toml>
syncrust init <profil.toml> --gauche <dossier> --droite <dossier> --mode sauvegarde|miroir|synchro
```

Codes de retour : 0 succès, 1 avertissements ou conflits, 2 erreurs, 3 abandon (garde-fou, programme « avant », trop d'erreurs).

## Serveur MCP (test et débogage)

`syncrust-mcp.exe --racine <dossier de test>` expose le moteur à un assistant IA via MCP (stdio).
Toutes les opérations de fichiers sont confinées au dossier racine : rien ne peut sortir de ce dossier.
Outils : `syncrust_version`, `syncrust_ecrire_fichier`, `syncrust_supprimer`, `syncrust_lister`,
`syncrust_creer_profil` (paramètre `options` pour toute option du profil), `syncrust_plan`, `syncrust_executer`,
`syncrust_etat`, `syncrust_lire_journal`, `syncrust_tester_filtre`, `syncrust_developper`.

Exemple de configuration client MCP :

```json
{"mcpServers":{"syncrust":{"command":"C:\\chemin\\syncrust-mcp.exe","args":["--racine","C:\\chemin\\_tests"]}}}
```

Confinement :
- `gauche`, `droite` et `dossier_etat` d'un profil (variables développées, chemins relatifs compris, qui s'entendent depuis la racine) doivent rester dans le dossier racine, sinon le profil est refusé.
- Les profils qui définissent `programme_avant` ou `programme_apres` sont refusés par tous les outils (y compris `syncrust_creer_profil` et un profil écrit avec `syncrust_ecrire_fichier`), car ils exécuteraient des commandes sur la machine. L'option `--autoriser-programmes` lève ce refus : à n'activer qu'en connaissance de cause.
- `syncrust_developper` ne développe ni les variables d'environnement du serveur ni `THISPATH` / `THISDRIVE`.

## Architecture

- `crates/syncrust-core` : cœur (profil, scan, comparaison, plan, exécution, état, journal), indépendant de toute interface.
- `crates/syncrust-cli` : ligne de commande.
- `crates/syncrust-mcp` : serveur MCP pour tester et déboguer les versions.
- Interface graphique (Tauri 2 + Svelte) prévue en v0.8, séparée du cœur.

## Compilation

```
cargo build --release
cargo test
```

Les exécutables Windows sont produits par GitHub Actions (artefact `syncrust-windows-x64`). Version minimale de Rust : 1.85.

## Licence

MIT.
