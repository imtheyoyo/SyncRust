# SyncRust

Programme de sauvegarde et de synchronisation de fichiers écrit en Rust, pour Windows 11 x64.
Application **portable** : tout (profils, journaux, thèmes, langues) vit dans le dossier `data\` à côté de l'exécutable.

## État

Version **0.3** (non publiée) — Windows avancé, en plus du moteur complet de la v0.2 :
- liens symboliques, jonctions et liens physiques (ignorés, suivis ou recopiés) ;
- copie de la sécurité NTFS (propriétaire, groupe, DACL, SACL) ;
- fichiers verrouillés : nouvelles tentatives, instantanés VSS, lecture avec le privilège de sauvegarde ; relance en administrateur ;
- partages réseau (`\\hote\partage`) avec identifiants dans un coffre de secrets chiffré ; variables de volume (`%LABEL=…%`, `%SERIAL=…%`) ;
- compression ZIP (un zip par fichier ou une archive unique) avec chiffrement AES-256.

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

Le format complet du profil est décrit dans [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md). Les options de la v0.3 ont toutes une valeur par défaut qui reproduit la v0.2 : un profil existant ne change pas de comportement.

## Options de profil de la v0.3

Les exemples ci-dessous s'ajoutent aux champs `nom`, `gauche`, `droite` et `mode` du profil ; une clé de premier niveau (`elevation`) se place avant la première section.

Une clé inconnue (faute de frappe) est ignorée mais signalée par un avertissement du journal (`profil : champ inconnu ignoré : liens.traitement`) ; `plan` et `syncrust_creer_profil` la renvoient aussi.

**Liens** (`[liens]`) : `fichiers` et `dossiers` valent `ignorer` (défaut), `suivre` (copie le contenu de la cible ; refusé en synchro) ou `copier_lien` (recrée le lien).

```toml
[liens]
fichiers = "copier_lien"
dossiers = "copier_lien"
corriger_cible = true      # réécrit les cibles absolues situées sous la racine source
liens_physiques = true     # recrée les liens physiques (sauvegarde et miroir)
```

**Sécurité NTFS** (`[securite]`) : copie de la sécurité avec les fichiers ; sans privilège, propriétaire, groupe et SACL sont retirés avec un avertissement.

```toml
[securite]
copier = true
proprietaire = true
groupe = true
dacl = true
sacl = false
comparer = true            # une sécurité seule modifiée donne une action « sécurité »
```

**Verrous et VSS** (`[verrous]`) : `vss` vaut `non` (défaut), `si_verrouille` ou `toujours` (administrateur requis).

```toml
[verrous]
essais = 3                 # nouvelles tentatives sur un fichier verrouillé
pause_s = 5
vss = "si_verrouille"
lecture_sauvegarde = true  # accès refusé : relecture avec le privilège de sauvegarde
```

**Élévation** (`elevation`, clé de premier niveau) : `indifferent` (défaut), `toujours` ou `jamais`. La CLI interactive relance l'exécution avec une invite UAC (`syncrust run --sans-elevation` l'évite) ; le serveur MCP échoue clairement, sans invite.

```toml
elevation = "toujours"
```

**Réseau** (`[reseau.gauche]`, `[reseau.droite]`) : `identifiant` est le NOM d'un secret du coffre, jamais un mot de passe.

```toml
[reseau.droite]
identifiant = "nas"
identifiant_d_abord = true
sans_identite_courante = false
ne_pas_deconnecter = false
```

SyncRust ne ferme jamais une connexion qu'il n'a pas ouverte : si le partage est déjà connecté sous un autre utilisateur que celui du coffre, l'exécution s'arrête avec une erreur claire ; fermez la connexion (`net use \\hote\partage /delete`) ou utilisez l'adresse IP du serveur.

**Secrets** (`[secrets]`) : protection du coffre, `fichier_cle` (défaut, sans saisie) ou `mot_de_passe` (mot de passe maître).

```toml
[secrets]
protection = "mot_de_passe"
```

**Compression** (`[compression]`) : `mode` vaut `aucune` (défaut), `par_fichier` (`x.ext` devient `x.ext.zip`) ou `unique` (une archive dans `droite`). Incompatible avec le mode synchro.

```toml
[compression]
mode = "unique"
nom_archive = "%PROFILENAME%.zip"
niveau = 6
chiffrement = "aes256"
mot_de_passe = "archive"   # nom d'un secret du coffre
```

Les variables `%LABEL=nom%` et `%SERIAL=1234-ABCD%` désignent un volume par son étiquette ou son numéro de série (`droite = '%LABEL=SAUVEGARDE%sauvegarde'`).

### Coffre de secrets : `syncrust secret`

```
syncrust secret ajouter nas --utilisateur sauvegarde   # le mot de passe est saisi sans écho (ou lu sur l'entrée standard)
syncrust secret lister                                 # les noms seulement
syncrust secret supprimer nas
```

Le coffre est chiffré dans `data\secrets\` à côté de l'exécutable (fichier-clé `coffre.cle`, portable). Avec `--protection mot-de-passe` (ou `--profil <profil.toml>`), il est protégé par un mot de passe maître, saisi ou lu dans la variable d'environnement `SYNCRUST_MOT_DE_PASSE_MAITRE`.

## Utilisation (CLI)

```
syncrust run  <profil.toml> [--simulation]
syncrust plan <profil.toml>
syncrust init <profil.toml> --gauche <dossier> --droite <dossier> --mode sauvegarde|miroir|synchro
```

Codes de retour : 0 succès, 1 avertissements ou conflits, 2 erreurs, 3 abandon (garde-fou, programme « avant », trop d'erreurs). Avec `verrous.vss = "toujours"`, un VSS qui n'a pas pu être activé (non élevé, non autorisé, volume non pris en charge) est un avertissement du rapport, donc code 1 ; en `si_verrouille` il reste dans le journal seulement.

## Serveur MCP (test et débogage)

`syncrust-mcp.exe --racine <dossier de test>` expose le moteur à un assistant IA via MCP (stdio).
Toutes les opérations de fichiers sont confinées au dossier racine : rien ne peut sortir de ce dossier.
Outils : `syncrust_version`, `syncrust_ecrire_fichier`, `syncrust_supprimer`, `syncrust_lister`,
`syncrust_creer_profil` (paramètre `options` pour toute option du profil), `syncrust_plan`, `syncrust_executer`,
`syncrust_etat`, `syncrust_lire_journal`, `syncrust_tester_filtre`, `syncrust_developper`.
Outils de la v0.3 : `syncrust_creer_lien`, `syncrust_lire_securite`, `syncrust_definir_securite`, `syncrust_definir_attributs`, `syncrust_verrouiller`, `syncrust_secret_definir`, `syncrust_secret_lister`, `syncrust_secret_supprimer`, `syncrust_lister_zip`.

Exemple de configuration client MCP :

```json
{"mcpServers":{"syncrust":{"command":"C:\\chemin\\syncrust-mcp.exe","args":["--racine","C:\\chemin\\_tests"]}}}
```

Options du serveur (toutes désactivées par défaut) :
- `--autoriser-programmes` : accepte les profils qui lancent des programmes.
- `--autoriser-vss` : accepte les profils qui demandent des instantanés VSS (`verrous.vss` autre que `non`) ; le serveur doit en plus être lancé en administrateur.
- `--racine-reseau \\hote\partage` (répétable) : autorise les chemins réseau sous ce préfixe pour `gauche`, `droite` et les sections `reseau`. Utiliser l'adresse IP plutôt que `localhost` pour un partage local.

```json
{"mcpServers":{"syncrust":{"command":"C:\\chemin\\syncrust-mcp.exe","args":["--racine","C:\\chemin\\_tests","--autoriser-vss","--racine-reseau","\\\\127.0.0.1\\sr_test"]}}}
```

Confinement :
- `gauche`, `droite` et `dossier_etat` d'un profil (variables développées, chemins relatifs compris, qui s'entendent depuis la racine) doivent rester dans le dossier racine, sinon le profil est refusé.
- Les profils qui définissent `programme_avant` ou `programme_apres` sont refusés par tous les outils (y compris `syncrust_creer_profil` et un profil écrit avec `syncrust_ecrire_fichier`), car ils exécuteraient des commandes sur la machine. L'option `--autoriser-programmes` lève ce refus : à n'activer qu'en connaissance de cause.
- Le coffre de secrets du serveur est toujours dans `<racine>\data\secrets` ; ses outils n'affichent jamais une valeur. Les chemins renvoyés par TOUS les outils (réponses et messages d'erreur, rapport et journal de `syncrust_executer` compris) sont relatifs à la racine, avec `/` (`.` pour la racine elle-même) : le chemin absolu de la racine, qui révélerait le nom de l'utilisateur, n'est jamais renvoyé. `syncrust_version` renvoie `"racine": "."`. Les journaux écrits sur disque ne sont pas modifiés. Un partage `--racine-reseau` reste tel quel.
- `syncrust_developper` ne développe ni les variables d'environnement du serveur ni `THISPATH` / `THISDRIVE`.
- v0.4 (en cours) : toute URL distante (`ftp://`, `ftpes://`, `ftps://`, `sftp://`) est refusée par défaut, dans `syncrust_creer_profil`, dans un profil écrit avec `syncrust_ecrire_fichier` et à l'exécution. `--hote-distant <préfixe d'URL>` (répétable) autorise un préfixe (protocole, hôte et port égaux) ; `--serveurs-test` autorisera les URL exactes des serveurs de test démarrés. Une URL avec identifiants (`user@`) est toujours refusée ; `distant.*.cle_privee` doit rester dans la racine.

## Architecture

- `crates/syncrust-core` : cœur (profil, scan, comparaison, plan, exécution, état, journal), indépendant de toute interface.
- `crates/syncrust-cli` : ligne de commande.
- `crates/syncrust-mcp` : serveur MCP pour tester et déboguer les versions.
- `crates/syncrust-distant` (v0.4, en cours) : clients FTP, FTPS et SFTP, injectés dans le moteur par la CLI et le serveur MCP. Protocoles : `ftp://` (en clair), `ftpes://` (TLS explicite), `ftps://` (TLS implicite), `sftp://`.
- `crates/syncrust-serveurs-test` (v0.4, en cours) : serveurs FTP/FTPS/SFTP de test sur 127.0.0.1, utilisés par les tests et par le serveur MCP, jamais inclus dans `syncrust.exe`.
- Interface graphique (Tauri 2 + Svelte) prévue en v0.6, séparée du cœur.

## Compilation

```
cargo build --release
cargo test
```

Les exécutables Windows sont produits par GitHub Actions (artefact `syncrust-windows-x64`). Version minimale de Rust : 1.89 (depuis la v0.4).

## Licence

MIT.
