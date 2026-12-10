# Plan d'architecture SyncRust v0.3 « Windows avancé »

## 0. Constats préalables

- **Dépôt** : `/home/claude/syncrust` n'est pas sur `main`. Il est sur la branche **`v0.2`** (992fc35). Le `main` local est resté en v0.1 (0403ab3). Il faut partir d'un `origin/main` à jour : faire `git fetch`, puis créer la branche d'intégration `v0.3`.
- **AGENTS.md** n'est pas dans la branche `v0.2`. Il est seulement dans le worktree `/home/claude/wt-agents` (branche `docs/agents`). Il cite encore une MSRV 1.75 en deux endroits, alors que la CI vérifie 1.85 : à corriger.
- **Spécifications** : l'outil Projects n'est pas disponible ici. J'ai travaillé sur les copies locales `/home/claude/spec/B_moteur.md` et `C_emplacements.md`, qui peuvent différer du Project. Une décision y est déjà prise (C §7.4) : « secrets chiffrés dans data\ (portable) ; DPAPI à éviter par défaut ».
- **Faits repris de la mémoire** :
  - pour l'élévation, l'utilisateur a laissé le meilleur choix à Claude, d'où l'élévation réglable par profil ;
  - S3, WebDAV et les clouds sont écartés : la v0.4 ne comprend que FTP/SFTP.
- **Faits vérifiés en ligne** (crates.io, documentation GitHub) :
  - Les runners Windows GitHub « run as administrators with UAC disabled » : ils sont donc élevés. `windows-latest` = Windows Server 2025.
  - `zip` 7.3.0 a une MSRV de 1.83. **La 7.4.0 et les suivantes exigent 1.88**, et les 9.8 et suivantes 1.89.
  - `zopfli` 0.8.4 exige 1.88 : il ne faut donc pas activer la fonctionnalité `deflate` de zip, qui l'inclut.
  - `windows-sys` 0.61 n'a **aucune** API VSS.
  - Le crate `windows` 0.62 fournit `IVssAsync`, `VSS_SNAPSHOT_PROP` et `VSS_CTX_*`, mais **pas `IVssBackupComponents`** (absent des métadonnées Win32). Aucun crate VSS « demandeur » mûr n'existe.

---

## 1. Architecture

### 1.1 Principes
1. **Aucune refonte du chemin disque existant.** `executer.rs` garde ses copies sûres. Les nouveautés passent par des **points d'accroche** posés une seule fois dans le Lot 0, et chaque lot travaille dans son propre module.
2. **Partie pure séparée de la partie Windows.** Chaque fonction Windows a un noyau pur testable sous Linux : SDDL, tampons de point d'analyse (reparse), correction de cible, décision de suivi, chemins d'instantané, chemins UNC, résolution de volume, décision d'élévation, horodatages ZIP. Les appels FFI restent en `#[cfg(windows)]`, derrière des traits remplaçables par des faux.
3. **Une session par exécution** (`Session`, objet RAII) qui possède les connexions réseau et les instantanés VSS. Sa destruction (`Drop`) libère tout, même en cas d'erreur ou de panique.
4. **Une seule écriture du schéma.** Le Lot 0 fige les types du profil, `Entree`, `Action`, `Rapport`, `Erreur` et le confinement MCP. Les lots A à D ne touchent plus aux types partagés.

### 1.2 Modules du cœur (`crates/syncrust-core/src/`)

| Module | Rôle | Lot |
|---|---|---|
| `session.rs` | `OptionsLancement`, `Session` (racines de lecture, instantanés, connexions, capacités de sécurité) | 0 |
| `win.rs` | utilitaires Windows : `chemin_large(&Path) -> Vec<u16>` (préfixe `\\?\`, `\\?\UNC\`), erreurs Win32 | 0 |
| `privileges.rs` | `est_eleve()`, `activer(Privilege)` (AdjustTokenPrivileges). Partagé par A et B, donc écrit **complet** dans le Lot 0 | 0 |
| `emplacement.rs` | trait `Emplacement` et exécuteur générique `executer_vers_emplacement` (corps écrit par le Lot D) | 0 (trait) / D |
| `securite.rs` | ACL : lecture/écriture SDDL, normalisation, empreinte, déclassement des composants | 0 (bouchon) / A |
| `liens.rs` | liens symboliques, jonctions, liens physiques ; anti-récursion ; tampons de point d'analyse | 0 (bouchon) / A |
| `verrous.rs` | `LecteurSource` : réessais, lecture depuis l'instantané, lecture de sauvegarde | 0 (bouchon) / B |
| `vss.rs` | `Instantanes` : FFI `IVssBackupComponents`, thread COM dédié | 0 (bouchon) / B |
| `elevation.rs` | décision `indifferent`/`toujours`/`jamais` | B |
| `secrets.rs` | `Secret`, `Coffre` (API et version en mémoire dans le Lot 0 ; coffre chiffré dans le Lot C) | 0 / C |
| `reseau.rs` | chemins UNC, WNetAddConnection2W/WNetCancelConnection2W, algorithme de connexion (spec C §2.3) | C |
| `volumes.rs` | énumération des volumes, résolution de `%LABEL=…%` et des variables voisines | C |
| `compression/{mod,par_fichier,unique,horodatage}.rs` | destinations ZIP qui implémentent `Emplacement` | D |

Modules existants modifiés **seulement par le Lot 0**, sauf indication : `profil.rs`, `moteur.rs`, `executer.rs`, `journal.rs`, `programmes.rs`, `garde.rs`, `erreur.rs`, `lib.rs`. Exceptions : `scan.rs`, `plan.rs` et `etat.rs` passent ensuite au Lot A ; `variables.rs` est réservé au Lot C.

### 1.3 Enchaînement v0.3 (`moteur::lancer_avec_options`)
```
 1. journal « Début »
 2. développement des variables (+ volumes, Lot C) puis Profil::verifier_coherence()
 3. elevation::verifier          → Err(ElevationRequise) : la CLI relance, le MCP échoue
 4. programme « avant »
 5. reseau::connecter_profil     → Session.connexions (avant tout accès aux dossiers)
 6. contrôles des dossiers (existence, distincts) ; création de la droite
 7. vss::Instantanes::preparer   (mode « toujours », jamais en simulation) → racines de lecture
 8. securite::preparer           (privilèges, système de fichiers capable d'ACL ; déclassement avec avertissement)
 9. scan gauche (racine de lecture) ; scan droite : disque, OU Emplacement::lister (ZIP)
    → combiner_scans (attributs, tailles, marquage « contient_ecartes »)
10. plan → garde-fous (inchangés)
11. exécution : disque (accroches ACL/liens/verrous) OU executer_vers_emplacement (ZIP)
12. état de base ; AUTOINC ; libération des instantanés (avant le programme « après »)
13. programme « après » ; déconnexion réseau (Drop de la Session)
14. journal, sous un nom unique
```

### 1.4 Trait `Emplacement` : c'est le moment, en version minimale
- **Décision** : créer le trait maintenant. En v0.3, il est implémenté **uniquement** par `ZipParFichier` et `ZipUnique`, et utilisé seulement pour la **destination** quand la compression est activée. Le disque local ne passe **pas** par le trait en v0.3 (aucun risque pour `executer.rs`).
- **Raison** : la destination ZIP est la première destination qui n'est pas un disque. FTP/SFTP (v0.4) implémenteront le même trait, ce qui le validera sur une deuxième famille. Le trait est synchrone (pas d'async dans le cœur ; un client asynchrone pourra être enveloppé en v0.4).
- Le trait reçoit un `Read` venu de `LecteurSource::ouvrir`. Les fichiers verrouillés et VSS fonctionnent donc aussi vers un ZIP, et la date posée est celle du contenu réellement lu.

### 1.5 Dépendances (licences compatibles MIT, MSRV 1.85)
```toml
[workspace]
resolver = "3"          # résolution qui respecte la MSRV (Cargo ≥ 1.84) : évite d'attirer une dépendance en 1.88+

[workspace.dependencies]
zip = { version = ">=7.3, <7.4", default-features = false, features = ["aes-crypto", "deflate-flate2-zlib-rs"] }
#  MIT ; zlib-rs (licence Zlib, pur Rust, MSRV 1.75) ; PAS « deflate » (zopfli 1.88) ; PAS « time » (épinglé) ni zstd (C)
aes-gcm  = "0.10.3"     # coffre ; partage aes 0.8/cipher 0.4 avec zip (0.10.3 corrige RUSTSEC-2023-0096)
argon2   = "0.5.3"      # mode « mot de passe maître » (MSRV 1.65)
getrandom = { version = "0.3", features = ["std"] }   # déjà tiré par zip/aes-crypto
zeroize  = "1"
rpassword = "7.5"       # CLI seulement (Apache-2.0, MSRV 1.85, windows-sys 0.61 commun)

# syncrust-core, cible windows
windows-sys = { version = "0.61", features = [
  "Win32_Foundation", "Win32_Security", "Win32_Security_Authorization",
  "Win32_Storage_FileSystem", "Win32_System_IO", "Win32_System_Ioctl",
  "Win32_System_Threading", "Win32_NetworkManagement_WNet" ] }
windows = { version = "0.62", features = ["Win32_Foundation", "Win32_System_Com", "Win32_Storage_Vss"] }  # MSRV 1.82
windows-link = "0.2"    # link!("vssapi.dll" … CreateVssBackupComponentsInternal / VssFreeSnapshotPropertiesInternal)

# syncrust-cli, cible windows (relance élevée)
windows-sys = { version = "0.61", features = ["Win32_Foundation", "Win32_UI_Shell", "Win32_System_Threading", "Win32_UI_WindowsAndMessaging"] }
```
- **Pas de `keyring`** : 4.x exige 1.88, et le gestionnaire d'identifiants Windows n'est pas portable.
- **Pas de `windows` 0.101 ni `windows-sys` 0.101** : MSRV 1.85 limite et `windows-sys` 0.61 est déjà dans le verrou ; inutile de doubler.
- **Std suffit** pour plusieurs besoins :
  - `CommandExt::raw_arg` ;
  - `symlink_file` et `symlink_dir` ;
  - `fs::hard_link` ;
  - `OpenOptionsExt::{custom_flags, share_mode}`, qui couvre la sémantique de sauvegarde (`FILE_FLAG_BACKUP_SEMANTICS`) et les verrous de test ;
  - `fs::read_link`.
- **À appeler soi-même** (pas de version stable dans std) : la création de jonction (FSCTL_SET_REPARSE_POINT), le type de point d'analyse (FSCTL_GET_REPARSE_POINT) et le nombre de liens physiques (GetFileInformationByHandle).
- **Lints** : ajouter `#![deny(clippy::undocumented_unsafe_blocks)]` dans `lib.rs`, pour imposer les commentaires `// SAFETY:` qu'exige AGENTS.md.

### 1.6 Testabilité sous Linux
- **Fonctions pures testées sous Linux** :
  - `securite::normaliser_sddl` ;
  - `liens::{corriger_cible, decider_suivi, analyser_reparse, tampon_jonction}` ;
  - `vss::chemin_dans_instantane` ;
  - `verrous::classer_echec` ;
  - `elevation::decider` ;
  - `reseau::racine_unc` et l'algorithme de connexion (avec un faux `Connecteur`) ;
  - `volumes::resoudre` (avec des listes factices) ;
  - `compression::horodatage` (encodage et décodage) ;
  - `Profil::verifier_coherence`.
- **Avec les vrais liens Unix** (`std::os::unix::fs::symlink`, `MetadataExt::{dev, ino, nlink}`) : les modes `suivre` et `copier_lien`, l'anti-récursion et les liens physiques se testent sous Linux. Seules les jonctions et les ACL exigent Windows.
- **Faux pour Linux** :
  - `vss::Instantanes::factice(table volume → dossier)` : un instantané simulé par un autre dossier ;
  - un ouvreur injectable qui renvoie `NatureEchec::Verrou` ou `AccesRefuse`, pour les réessais, la lecture depuis l'instantané et la date de l'instantané.
- **Entièrement testables sous Linux** : le ZIP (pur Rust) et le coffre.
- **Recommandation forte** : installer dans le conteneur la cible `x86_64-pc-windows-msvc` (seulement la bibliothèque standard) pour lancer `cargo check/clippy --target x86_64-pc-windows-msvc --workspace --all-targets`. Le code `cfg(windows)` est ainsi vérifié sans éditeur de liens, avant chaque poussée. À confirmer : que le proxy laisse passer `rustup`.

---

## 2. Schéma du profil v0.3

Toutes les sections sont `#[serde(default)]`. Un profil v0.2 se comporte **à l'identique** : liens ignorés, aucun réessai, pas de VSS, pas d'ACL, pas de compression, élévation indifférente.

| Champ | Défaut | Rôle |
|---|---|---|
| `elevation` | `indifferent` | `indifferent` / `toujours` (non élevé : relance en CLI interactive, sinon échec clair) / `jamais` (élevé : échec) |
| `[securite]` `copier` | `false` | copie la sécurité NTFS à la copie et à la création de dossier |
| `proprietaire`, `groupe`, `dacl` | `true` | composants copiés si `copier` |
| `sacl` | `false` | exige SeSecurityPrivilege |
| `comparer` | `false` | une sécurité seule différente donne une action « ACL » (sauvegarde/miroir) |
| `[liens]` `fichiers`, `dossiers` | `ignorer` | `ignorer` / `suivre` / `copier_lien` (`dossiers` couvre les liens de dossier et les jonctions) |
| `corriger_cible` | `true` | `copier_lien` : réécrit les cibles **absolues** situées sous la racine source |
| `ignorer_jonctions_systeme` | `true` | une jonction cachée+système (compatibilité) n'est jamais suivie |
| `liens_physiques` | `false` | recrée à destination les liens physiques entre fichiers du même groupe |
| `[verrous]` `essais` | `0` | nouvelles tentatives sur fichier verrouillé (0 = échec immédiat) |
| `pause_s` | `5` | pause entre tentatives |
| `vss` | `non` | `non` / `si_verrouille` (instantané créé au premier verrou) / `toujours` (scan et copie depuis l'instantané) |
| `lecture_sauvegarde` | `false` | accès refusé : relecture avec SeBackupPrivilege |
| `[reseau.gauche]` / `[reseau.droite]` | absents | `identifiant` (nom d'une entrée du **coffre**), `identifiant_d_abord`, `sans_identite_courante`, `ne_pas_deconnecter` (tous `false`) |
| `[compression]` `mode` | `aucune` | `aucune` / `par_fichier` (`x.ext` devient `x.ext.zip`) / `unique` |
| `niveau` | `6` | 0 (stocké) à 9 |
| `chiffrement` | `aucun` | `aucun` / `aes256` (format AE-2) |
| `mot_de_passe` | `""` | **nom** d'une entrée du coffre, jamais le mot de passe |
| `nom_archive` | `"%PROFILENAME%.zip"` | mode `unique` : nom de fichier simple dans `droite` (variables permises) |
| `non_compresses` | jpg, png, zip, 7z, mp3, mp4, docx, xlsx… | extensions stockées sans compression |

**`Profil::verifier_coherence() -> Result<()>`** est pure. Elle est appelée par le moteur, `calculer_plan` (CLI et MCP) et `syncrust_creer_profil`. Elle refuse avec un message clair :
- une compression en mode `synchro` ;
- une décision qui écrirait à gauche depuis le ZIP (`deux_cotes` autre que `gauche_ecrase`/`rien`/absent, ou `seulement_droite = copier`) ;
- une compression combinée avec `methode_lente`, `securite.copier`, `copier_lien` ou `liens_physiques` ;
- le mode `unique` avec `versions.droite` ;
- un `nom_archive` vide ou contenant `\ / :` ;
- `aes256` sans compression ou sans `mot_de_passe` ;
- `niveau` > 9 ;
- `suivre` en `synchro` ;
- `securite.comparer` sans `copier`, ou en `synchro`.

**Exemple A (NTFS, miroir vers un NAS)**
```toml
nom = "Documents vers NAS"
gauche = 'D:\Documents'
droite = '\\nas\sauvegardes\Documents'
mode = "miroir"
elevation = "toujours"

[decisions]
seulement_droite = "supprimer"

[securite]
copier = true
proprietaire = true
groupe = true
dacl = true
sacl = false
comparer = true

[liens]
fichiers = "copier_lien"
dossiers = "copier_lien"
corriger_cible = true
ignorer_jonctions_systeme = true
liens_physiques = true

[verrous]
essais = 2
pause_s = 5
vss = "si_verrouille"
lecture_sauvegarde = true

[reseau.droite]
identifiant = "nas-sauvegarde"      # entrée de data\secrets\ ; aucun mot de passe dans le profil
identifiant_d_abord = true
sans_identite_courante = false
ne_pas_deconnecter = false
```
**Exemple B (archive chiffrée tournante sur disque USB)**
```toml
nom = "Projets chiffrés"
gauche = 'D:\Projets'
droite = '%LABEL=SAUVEGARDE%Archives'   # → E:\Archives ; refusé si deux volumes portent cette étiquette (sauf %IGNORE_ERR%)
mode = "sauvegarde"

[autoinc]
actif = true
min = 1
max = 7

[compression]
mode = "unique"
nom_archive = "projets_%AUTOINC%.zip"
niveau = 6
chiffrement = "aes256"
mot_de_passe = "archive-projets"
non_compresses = ["jpg", "png", "zip", "7z", "mp4", "mp3"]

[verrous]
vss = "toujours"
```

---

## 3. Règles de sécurité

### 3.1 Perte de données (invariants à ajouter à ARCHITECTURE.md)

**VSS**
- Contexte **non persistant, sans writers, libéré automatiquement** (`VSS_CTX_FILE_SHARE_BACKUP`, type `VSS_BT_COPY`). Si le processus meurt, Windows supprime l'instantané : jamais d'instantané orphelin, et aucun effet sur les « versions précédentes » ni sur les points de restauration.
- Aucun instantané en **simulation** ni pour `plan`.
- On ne lit que dans un instantané ; on n'y écrit jamais.
- Libération juste après l'exécution, avant le programme « après ».
- **Règle critique** : la date posée sur la destination est **celle du fichier réellement lu** (instantané), lue **avant** la copie. Une date « vivante » posée sur un contenu plus ancien rendrait la sauvegarde périmée sans que rien ne le signale. `ContenuCopie.mtime` porte cette date.
- Chemin réseau ou volume non pris en charge : un avertissement, puis on continue sans VSS.
- La lecture de sauvegarde (SeBackupPrivilege) **ne contourne pas** un verrou de partage. Elle ne règle que l'accès refusé. Le verrou exclusif reste du ressort de VSS.

**Liens**
- Règle v0.2 maintenue : on n'écrit et ne supprime jamais **à travers** un lien.
- En `copier_lien`, remplacer ou supprimer un lien n'agit que sur **le lien** : `remove_file` pour un lien de fichier, `remove_dir` pour un lien de dossier ou une jonction. Jamais `remove_dir_all`, jamais la cible.
- `suivre` n'est permis que du côté lu (gauche en sauvegarde/miroir), et refusé en synchro.
- **Un lien d'un côté et un élément réel de l'autre donnent un conflit**, sans suppression automatique.
- Anti-récursion obligatoire (chemins canoniques) :
  - une cible sous la racine, une cible qui contient la racine ou une cible qui chevauche un lien déjà suivi est ignorée avec un avertissement ;
  - le marqueur `syncrust.scan` force un double scan, **jamais** un cycle (cible ancêtre du chemin physique courant) ;
  - garde de profondeur : 64 liens suivis.
- Les liens ne sont jamais mis en version.
- Les points d'analyse cloud (fichiers à la demande) restent des fichiers ordinaires : `is_symlink()` est faux pour eux.
- **Liens physiques** : un lien n'est créé que vers un fichier **de la destination**, déjà copié ou à jour. Il passe par `<nom>.syncrust.tmp`, puis un renommage, avec les mêmes garanties que la copie (version créée avant le renommage).

**ACL**
- La sécurité est appliquée au **temporaire avant le renommage** : le fichier final n'est jamais visible avec de mauvais droits.
- Échec de la DACL sur un fichier : **destination inchangée**, erreur (on refuse plutôt que d'écrire avec des droits faux).
- Système de fichiers sans ACL persistantes (`FILE_PERSISTENT_ACLS` absent), ou premier `ERROR_NOT_SUPPORTED`/`ERROR_INVALID_FUNCTION` : **un seul** avertissement, et la copie d'ACL est désactivée pour la suite de l'exécution.
- Propriétaire, groupe ou SACL sans le privilège : déclassement avec **un** avertissement, puis DACL seule.
- On ne touche jamais aux ACL des racines, ni à celles de la source en sauvegarde/miroir.
- Héritage : on copie les ACE explicites et le drapeau « protégé ». Les ACE héritées sont recalculées par SetNamedSecurityInfoW, et ignorées dans l'empreinte.

**ZIP**
- Une archive existante n'est **jamais modifiée sur place**. Le mode `unique` reconstruit dans `<nom>.zip.syncrust.tmp`, dans le même dossier :
  - les entrées inchangées sont recopiées brutes (`raw_copy_file` : sans déchiffrer, ancien mot de passe conservé) ;
  - l'archive est relue et vérifiée (répertoire central, entrées nouvelles) ;
  - puis elle remplace l'ancienne par un renommage atomique.
- Erreur ou abandon (`max_erreurs`) : temporaire supprimé, **ancienne archive intacte**.
- Une entrée dont la nouvelle version n'a pas pu être écrite **garde son ancienne version**.
- Plan vide : archive non réécrite (date inchangée).
- **Marqueur SyncRust** dans le commentaire d'archive (`syncrust:par_fichier:1` / `syncrust:unique:1`). Une archive sans marqueur n'est jamais remplacée ni supprimée (erreur). En mode `par_fichier`, les fichiers non `.zip` et les `.zip` étrangers de la destination sont **ignorés avec avertissement**, jamais supprimés.
- Les garde-fous s'appliquent au plan, comme d'habitude. Pas de versions en mode `unique` : on recommande la rotation `%AUTOINC%`. En mode `par_fichier`, les versions vont dans `$SRV$` (`x.txt [date].zip`).
- Les noms d'entrée invalides lus dans une archive (`..`, absolu, lecteur) sont conservés tels quels et ne sont jamais interprétés.

**Réseau et secrets**
- Connexion temporaire sans nom local (`CONNECT_TEMPORARY`). Jamais `CONNECT_UPDATE_PROFILE` : rien n'est écrit dans le profil Windows.
- On ne déconnecte que ce qu'on a créé ; pas de déconnexion forcée. **Cette règle prévaut sur la spec C §2.3** (qui prévoyait, avec `ne_pas_deconnecter`, de fermer puis rouvrir une connexion existante sous un autre utilisateur) : décision de l'utilisateur, une connexion existante sous un autre utilisateur n'est **jamais** fermée, ni en simulation, ni pour `plan`, ni en exécution réelle, avec ou sans `ne_pas_deconnecter` ; l'exécution s'arrête avec une erreur claire (utilisateur existant cité, commande `net use \\hote\partage /delete` ou adresse IP du serveur proposées).
- Échec de connexion : arrêt avant le scan, journal écrit.
- **Le mot de passe n'apparaît jamais** dans le journal, le rapport, les messages ni la sortie MCP (test de recherche automatique). Le nom d'utilisateur, lui, est journalisé (spec).
- `Secret` : `Debug` masqué, `zeroize`, pas de `Serialize`.
- La variable `SYNCRUST_MOT_DE_PASSE_MAITRE` (mode mot de passe maître) est **retirée de l'environnement des programmes avant/après** (`env_remove`).

**Élévation**
- Relance seulement par la CLI, dans une console interactive.
- Jamais depuis le MCP ni une exécution non interactive : échec clair, code 2.
- Le programme « avant » ne s'exécute pas si l'élévation est refusée.

### 3.2 Confinement MCP (Lot 0, `outils.rs`)

| Champ ou outil | Règle |
|---|---|
| `liens.* = suivre` | `OptionsLancement.confinement = racine` : un lien dont la cible canonique sort de la racine n'est **pas suivi** (avertissement) |
| `syncrust_supprimer` | **Défaut v0.2 à corriger** : `resoudre` suit les liens, donc supprimer `d/lien` pointant vers `g/` ferait `remove_dir_all(g)`. Correction : parent canonique, dernier composant non suivi ; un lien est supprimé seul |
| `syncrust_creer_lien` (nouveau) | chemin du lien **et** cible (relative, résolue depuis le parent) dans la racine ; pour un lien physique, le fichier existant aussi (sinon un lien physique vers un fichier hors racine permettrait d'en lire le contenu) |
| `reseau.*`, chemins UNC | refusés, sauf préfixe déclaré par `--racine-reseau \\hote\partage` (contrôle lexical, insensible à la casse, sans `..`) |
| Coffre | coffre MCP **toujours** dans `<racine>\data\secrets\` (mode fichier-clé), jamais à côté de l'exécutable ; outils en écriture seule, aucune valeur renvoyée |
| `verrous.vss ≠ non` | refusé sauf `--autoriser-vss` |
| `elevation` | jamais de relance ; message clair |
| `compression.nom_archive` | développé puis figé comme les filtres (sans environnement, aucun `%` restant) ; nom simple |
| Variables de volume | traitées comme l'environnement : non développées avec `sans_environnement`, d'où le refus générique existant (pas de fuite des étiquettes) |
| `syncrust_verrouiller` (nouveau) | chemin dans la racine, au plus 300 s, au plus 16 verrous, tous libérés à l'arrêt du serveur |
| `syncrust_lire_securite` (nouveau) | chemin dans la racine ; SID remplacés par des alias (`UTILISATEUR_COURANT`, noms des SID connus) pour que les rapports de recette n'exposent aucun SID ni nom d'utilisateur |
| `syncrust_definir_securite` (nouveau, Lot A) | DACL seule, dans la racine ; ajoute **toujours** un contrôle total explicite pour l'utilisateur courant (impossible de s'enfermer dehors) |

`Config` du MCP perd `Copy` : `{ autoriser_programmes, autoriser_vss, racines_reseau: Vec<String> }`.

---

## 4. Interfaces à figer (Lot 0)

```rust
// profil.rs : types des §2 (Elevation, Securite, TraitementLien, Liens, ModeVss, Verrous,
// ConnexionReseau, Reseau, ModeCompression, Chiffrement, Compression) + champs du Profil
impl Profil { pub fn verifier_coherence(&self) -> Result<()>; }

// scan.rs
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entree { /* champs v0.2 */,
    pub lien: Option<Lien>,                 // copier_lien : l'élément EST un lien (non parcouru)
    pub securite: Option<u64>,              // empreinte SDDL normalisée (securite.comparer)
    pub contient_ecartes: bool,             // dossier : contenu écarté ⇒ jamais « vidable »
    pub identite: Option<IdentiteFichier>,  // liens_physiques, si nb_liens > 1
}
#[derive(Debug, Clone, PartialEq, Eq)] pub struct Lien { pub nature: NatureLien, pub cible: String }
#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum NatureLien { SymboliqueFichier, SymboliqueDossier, Jonction }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)] pub struct IdentiteFichier { pub volume: u64, pub index: u64 }
pub struct OptionsScan<'a> { pub filtre: &'a Filtre, pub attributs: &'a Attributs, pub liens: &'a Liens,
    pub securite: Option<crate::securite::Composants>, pub versionne: bool, pub confinement: Option<&'a Path> }
pub fn scanner_avec(racine: &Path, o: &OptionsScan) -> Result<ResultatScan>;   // ResultatScan gagne `avertissements: Vec<String>`
pub fn combiner_scans(profil: &Profil, g: ResultatScan, d: ResultatScan) -> (CarteEntrees, CarteEntrees, Vec<String>);

// plan.rs
pub enum Action { /* v0.2 */, CopierLienGaucheVersDroite(String), CopierLienDroiteVersGauche(String),
    CopierSecuriteGaucheVersDroite(String), CopierSecuriteDroiteVersGauche(String) }
// Plan : #[serde(skip)] pub groupes_liens_physiques: Vec<Vec<String>>
// MCP : copier_lien_g_vers_d, copier_lien_d_vers_g, copier_securite_g_vers_d, copier_securite_d_vers_g
// garde : CopierLien* compte comme copie (et remplacement si la cible existe) ; CopierSecurite* ne compte pas

// executer.rs : Rapport += liens_copies, liens_physiques_crees, securites_copiees, lus_depuis_instantane, reessais
//               Contexte : racine_lecture(cote) ≠ racine_ecriture(cote) ; copie via LecteurSource

// erreur.rs
ElevationRequise(String), Reseau(String), Volume(String), Secret(String), Archive(String)

// session.rs
#[derive(Debug, Clone, Default)]
pub struct OptionsLancement { pub verbeux: bool, pub interactif: bool,
    pub coffre: Option<std::sync::Arc<crate::secrets::Coffre>>,
    pub confinement: Option<PathBuf>, pub racines_reseau: Vec<String>, pub autoriser_vss: bool }
pub struct Session { pub racine_lecture_gauche: PathBuf, pub racine_lecture_droite: PathBuf,
    pub instantanes: crate::vss::Instantanes, pub connexions: Vec<crate::reseau::Connexion>,
    pub securite: crate::securite::Capacites }
// moteur.rs
pub fn lancer_avec_options(p: &Profil, simulation: bool, journaux: &Path, o: &OptionsLancement) -> Result<Rapport>;
pub fn calculer_plan(p: &Profil, o: &OptionsLancement) -> Result<(Plan, Vec<String>)>; // CLI et MCP ; jamais de VSS
// lancer / lancer_avec : conservés comme enveloppes

// verrous.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)] pub enum OrigineLecture { Directe, Instantane, Sauvegarde, LienPhysique }
pub struct ContenuCopie { pub octets: u64, pub mtime: SystemTime, pub origine: OrigineLecture, pub tentatives: u32 }
pub struct Lecture { pub fichier: std::fs::File, pub taille: u64, pub mtime: SystemTime, pub origine: OrigineLecture }
pub enum NatureEchec { Verrou, AccesRefuse, Autre }
pub fn classer_echec(e: &std::io::Error) -> NatureEchec;          // 32/33 → Verrou, 5 → AccesRefuse
impl<'a> LecteurSource<'a> {
    pub fn nouveau(cfg: &'a Verrous, instantanes: &'a crate::vss::Instantanes) -> Self;
    pub fn copier(&self, src: &Path, dst: &Path) -> std::io::Result<ContenuCopie>;  // bouchon : fs::copy + métadonnées lues AVANT
    pub fn ouvrir(&self, src: &Path) -> std::io::Result<Lecture>;
}

// vss.rs
impl Instantanes {
    pub fn aucun() -> Self;
    pub fn preparer(p: &Profil, simulation: bool, o: &OptionsLancement, j: &mut Journal) -> Self;
    pub fn racine_lecture(&self, racine: &Path) -> PathBuf;
    pub fn couvrir(&self, chemin_vivant: &Path) -> Result<PathBuf, String>;  // si_verrouille : création à la demande (RefCell)
}
pub fn chemin_dans_instantane(peripherique: &str, point_montage: &str, chemin: &str) -> Option<String>; // pur

// privileges.rs (complet dans le Lot 0)
pub enum Privilege { Sauvegarde, Restauration, Securite, PriseDePossession, LienSymbolique }
pub fn est_eleve() -> bool;  pub fn activer(p: Privilege) -> bool;   // faux hors Windows

// securite.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)] pub struct Composants { pub proprietaire: bool, pub groupe: bool, pub dacl: bool, pub sacl: bool }
pub fn preparer(p: &Profil, simulation: bool) -> Capacites;
pub fn appliquer(source: &Path, cible: &Path, c: &Capacites) -> Result<(), String>;
pub fn empreinte(chemin: &Path, c: Composants) -> std::io::Result<u64>;
pub fn normaliser_sddl(sddl: &str, c: Composants) -> String;   // pur : retire les ACE « ID », garde l'ordre et le « P »

// liens.rs
pub fn copier_lien(src: &Path, dst: &Path, racines: (&Path, &Path), corriger: bool) -> Result<NatureLien, String>;
pub fn supprimer_lien(chemin: &Path) -> std::io::Result<()>;
pub fn corriger_cible(cible: &str, racine_src: &str, racine_dst: &str) -> Option<String>;
pub enum DecisionSuivi { Suivre, Ignorer(String) }
pub fn decider_suivi(cible: &str, racine: &str, suivis: &[String], ancetres: &[String], marqueur: bool) -> DecisionSuivi;
pub fn analyser_reparse(tampon: &[u8]) -> Option<Lien>;   pub fn tampon_jonction(cible: &str) -> Vec<u8>;

// secrets.rs
impl Secret { pub fn nouveau(u: &str, mdp: &str) -> Secret; pub fn utilisateur(&self) -> &str; pub fn mot_de_passe(&self) -> &str }
pub enum Protection { FichierCle, MotDePasse(zeroize::Zeroizing<String>) }
impl Coffre { pub fn en_memoire() -> Coffre; pub fn ouvrir(dossier: &Path, p: Protection) -> Result<Coffre>;
    pub fn lire(&self, nom: &str) -> Result<&Secret>; pub fn definir(&mut self, nom: &str, s: Secret) -> Result<()>;
    pub fn supprimer(&mut self, nom: &str) -> Result<bool>; pub fn noms(&self) -> Vec<String> }
pub fn dossier_donnees() -> Option<PathBuf>;   // <dossier de l'exe>\data

// emplacement.rs
pub struct MetaSource { pub taille: u64, pub mtime: SystemTime }
pub struct Ecriture { pub octets: u64, pub version: Option<PathBuf> }
pub trait Emplacement {
    fn description(&self) -> String;
    fn lister(&mut self, filtre: &Filtre) -> Result<ResultatScan>;
    fn creer_dossier(&mut self, chemin: &str) -> std::result::Result<(), String>;
    fn ecrire_fichier(&mut self, chemin: &str, source: &mut dyn std::io::Read, meta: &MetaSource) -> std::result::Result<Ecriture, String>;
    fn supprimer(&mut self, chemin: &str, est_dossier: bool) -> std::result::Result<Option<PathBuf>, String>;
    fn finaliser(&mut self, journal: &mut Journal) -> std::result::Result<(), String>;
    fn abandonner(&mut self);
}
pub fn executer_vers_emplacement(p: &Profil, plan: &Plan, simulation: bool, j: &mut Journal,
    lecteur: &LecteurSource, dest: &mut dyn Emplacement) -> Rapport;
// compression/mod.rs (bouchon) :
pub fn ouvrir_destination(p: &Profil, coffre: Option<&Coffre>) -> Result<Option<Box<dyn Emplacement>>>;
pub fn lister_archive(chemin: &Path, coffre: Option<&Coffre>, mdp: Option<&str>, verifier: bool) -> Result<Vec<EntreeArchive>>;

// reseau.rs / volumes.rs (signatures C)
pub fn racine_unc(chemin: &str) -> Option<String>;
pub fn connecter_profil(p: &Profil, coffre: Option<&Coffre>, o: &OptionsLancement, j: &mut Journal) -> Result<Vec<Connexion>>;
pub struct InfoVolume { pub chemin_guid: String, pub points_montage: Vec<String>, pub etiquette: String, pub serie: u32 }
pub fn resoudre(variable: &str, volumes: &[InfoVolume], ignorer_err: bool) -> Option<Result<String, String>>;
```

---

## 5. Lots

### Lot 0 : socle et corrections (série, fusionné **avant** A à D)
Développeur Rust, effort `high`, environ 900 lignes avec tests.
- **Contenu** :
  - tout le §4 (types, bouchons, accroches dans `executer.rs` et `moteur.rs`, `Session`) ;
  - `privileges.rs` et `win.rs` complets ;
  - dépendances et `Cargo.lock` en une fois ; version 0.3.0 ;
  - confinement MCP du §3.2, `Config`, correction de `syncrust_supprimer` ;
  - fichiers d'outils MCP par lot (`outils_ntfs.rs`, `outils_verrous.rs`, `outils_secrets.rs`, `outils_zip.rs`, chacun avec `liste()` et `appeler()`) ;
  - fichiers de tests vides `v03_*` ; étapes CI (§7) ;
  - CLI : affichage des nouvelles actions, sous-commande `secret` (bouchon), interception d'`ElevationRequise` (bouchon de relance).
- **Correction 1, `cmd`** (`programmes.rs`) : si le nom de la commande (après le dernier `\` ou `/`, sans casse) vaut `cmd` ou `cmd.exe`, chaque argument passe par `raw_arg`. Les `.bat` gardent l'échappement de std. Documenter que cmd interprète `& | < > ^` dans les valeurs de variables.
- **Correction 2, journal** : `Journal::ecrire_fichier_unique(dossier, base) -> io::Result<PathBuf>` réserve le nom avec `create_new(true)` : `nom_AAAAMMJJ-HHMMSS.log`, puis `_2`, `_3`… (borné à 1000). Utilisé aussi par `echec()`.
- **Correction 3, dossier conservé** :
  - le scan marque `contient_ecartes` sur le dossier parent de tout élément écarté (filtre, attributs, nom réservé, lien ignoré) ;
  - `combiner_scans` marque les parents des éléments retirés par `retirer_ecartes_par_attributs` et `filtrer_tailles` ;
  - `plan::resoudre_dossiers` saute ces dossiers : ni action ni avertissement « seront supprimé(s) ».
- **Critères d'acceptation** :
  - [ ] Les tests v0.2 passent, avec pour seule retouche les littéraux `Entree { …, ..Default::default() }`.
  - [ ] Les profils v0.2 sont relus à l'identique (aller-retour TOML).
  - [ ] Une table de tests couvre `verifier_coherence`.
  - [ ] Deux exécutions dans la même seconde donnent deux journaux.
  - [ ] Test Windows : `cmd /C echo ok> "<dossier avec espace>\o.txt"` crée le fichier.
  - [ ] Miroir avec un dossier dont le contenu est exclu : aucune `SupprimerDroite`, aucun avertissement, code 0, deux fois de suite.
  - [ ] Confinement : tests `stdio` (lien supprimé seul, cible intacte ; UNC refusé ; VSS refusé sans l'option).
  - [ ] En CI : `est_eleve()` vrai avec `SYNCRUST_CI_ADMIN=1`, `activer(Sauvegarde)` vrai.
- **Recette** :
  - R-50 journal unique ;
  - R-51 guillemets dans les arguments de cmd ;
  - R-52 dossier conservé sans avertissement (R-38 bis) ;
  - R-53 profil v0.2 inchangé ;
  - R-82 `syncrust_supprimer` sur un lien.

### Lot A : sécurité NTFS et liens
Développeur, effort `high` (cœur).
- **Fichiers possédés** : `securite.rs`, `liens.rs`, partie liens et sécurité de `scan.rs` (`parcourir`), comparaisons et nouvelles actions de `plan.rs`, `etat.rs` (liens en synchro), `outils_ntfs.rs`, `tests/v03_liens.rs`, `tests/v03_ntfs_windows.rs`, `tests/stdio_v03_ntfs.rs`.
- **Contenu** :
  - **Liens** :
    - point d'analyse lu par FSCTL_GET_REPARSE_POINT, d'où `analyser_reparse` (symlink ou point de montage) ;
    - création : `symlink_file`/`symlink_dir` ; jonction par CreateDirectoryW, puis FSCTL_SET_REPARSE_POINT avec le tampon `\??\C:\…` et le nom affiché ;
    - une jonction vers un chemin UNC ou sur un partage donne une erreur claire.
  - **ACL** :
    - GetNamedSecurityInfoW/SetNamedSecurityInfoW avec `PROTECTED_`/`UNPROTECTED_DACL_SECURITY_INFORMATION` selon la source ; SDDL obtenu par ConvertSecurityDescriptorToStringSecurityDescriptorW ;
    - préfixe `\\?\` sur tous les chemins ;
    - attention : l'ACL d'un dossier existant se propage à ses enfants (coûteux), d'où son application à la création du dossier.
  - **Liens physiques** (objectif secondaire, reportable en v0.4 si le lot déborde) : identité par GetFileInformationByHandle, groupes dans `Plan.groupes_liens_physiques`, lien créé sur le temporaire puis renommé.
  - **Outils MCP** : `syncrust_creer_lien` (types `symbolique_fichier|symbolique_dossier|jonction|physique`), `syncrust_lire_securite`, `syncrust_definir_securite`, `syncrust_definir_attributs` ; `syncrust_lister` enrichi de `lien` et `attributs`.
- **Critères d'acceptation** :
  - [ ] `ignorer` : comportement v0.2 (R-39).
  - [ ] `suivre` : jonction ou lien de dossier vers un dossier hors racine, contenu copié en fichiers réels ; lien vers un ancêtre ignoré avec avertissement, pas de boucle ; `syncrust.scan` force le double scan, jamais un cycle.
  - [ ] `copier_lien` : lien relatif recréé à l'identique ; jonction absolue sous la base réécrite vers la destination ; cible hors base inchangée ; lien face à un dossier réel donne un conflit sans suppression ; le miroir supprime un lien orphelin seul, la cible reste intacte ; simulation sans écriture.
  - [ ] ACL : une ACE explicite de la source se retrouve à la destination ; le drapeau « protégé » est conservé ; le propriétaire est copié quand le processus est élevé (CI) ; SACL sans privilège : un avertissement ; FAT ou exFAT : un avertissement unique ; échec de DACL : destination inchangée.
  - [ ] `comparer` : une DACL modifiée seule donne `copier_securite_g_vers_d` sans copie de contenu ; le passage suivant est vide.
  - [ ] Liens physiques : deux liens à la source donnent `nlink = 2` à destination, journal « lien physique créé ».
  - [ ] Tests purs et tests de liens Unix verts sous Linux.
- **Recette** :
  - R-54 suivre une jonction ;
  - R-55 anti-récursion ;
  - R-56 copier un lien relatif ;
  - R-57 jonction corrigée ;
  - R-58 conflit lien/dossier ;
  - R-59 le miroir supprime le lien seul ;
  - R-60 copie d'ACL ;
  - R-61 ACL seule modifiée ;
  - R-62 liens physiques.

### Lot B : fichiers verrouillés, VSS, élévation
Développeur, effort `high`. AGENTS.md conseille Fable 5.2 pour VSS.
- **Fichiers possédés** : `verrous.rs`, `vss.rs`, `elevation.rs`, `crates/syncrust-cli/src/elevation.rs`, `outils_verrous.rs`, `tests/v03_verrous.rs`, `tests/v03_vss_windows.rs`.
- **Contenu** :
  - **Chaîne de lecture** : copie directe ; sur verrou, `essais` × `pause_s` ; puis VSS (`couvrir`, copie depuis l'instantané, date de l'instantané) ; sur accès refusé avec `lecture_sauvegarde`, activation de SeBackupPrivilege et ouverture `custom_flags(FILE_FLAG_BACKUP_SEMANTICS)` suivie d'un `io::copy` (perte des flux alternatifs (ADS) dans ce repli, à documenter).
  - **VSS** :
    - thread MTA dédié ; `IVssBackupComponents` déclaré avec `windows_core::interface` (IID 665c1d5f-c218-414d-a05d-7fef5f9d5c86) ;
    - l'**ordre de la vtable est à recopier depuis `vsbackup.h`** du SDK installé sur le runner (l'afficher dans une étape CI) ;
    - séquence : InitializeForBackup, SetContext(FILE_SHARE_BACKUP), SetBackupState(false, false, VSS_BT_COPY), StartSnapshotSet, AddToSnapshotSet (volume de GetVolumePathNameW), PrepareForBackup et DoSnapshotSet (attente sur IVssAsync), GetSnapshotProperties pour `m_pwszSnapshotDeviceObject`, puis libération ;
    - CoInitializeSecurity une seule fois (`RPC_E_TOO_LATE` toléré).
  - **Élévation** : `decider` (pur), `verifier` ; relance CLI par ShellExecuteExW `runas` + attente + GetExitCodeProcess, seulement si la console est interactive ; option CLI `--sans-elevation`.
  - **Outil MCP** : `syncrust_verrouiller {chemin, secondes, mode: exclusif|lecture_partagee}` (thread qui garde `share_mode(0)`).
- **Critères d'acceptation** :
  - [ ] Verrou relâché pendant les réessais : copie réussie, journal « nouvelle tentative i/n » ; verrou maintenu : erreur après n+1 essais, destination intacte.
  - [ ] Processus élevé (CI), `si_verrouille` : fichier verrouillé copié depuis l'instantané, date de destination = date dans l'instantané, `lus_depuis_instantane` = 1.
  - [ ] `toujours` : un fichier créé après l'instantané n'est pas copié dans ce passage.
  - [ ] Aucun instantané restant après l'exécution (compte `Win32_ShadowCopy` avant et après).
  - [ ] Non élevé : avertissement « VSS indisponible : élévation requise ».
  - [ ] Simulation : aucun instantané.
  - [ ] Lecture de sauvegarde : un fichier interdit en lecture à l'utilisateur (ACE de refus) est copié quand le processus est élevé.
  - [ ] Table de `decider` ; MCP + `toujours` non élevé : message clair, code 2.
- **Recette** :
  - R-63 réessais (MCP `syncrust_verrouiller`) ;
  - R-64 échec après réessais ;
  - R-65 VSS si verrouillé (CLI en console administrateur) ;
  - R-66 VSS toujours ;
  - R-67 lecture de sauvegarde ;
  - R-68 relance avec invite UAC (utilisateur) ;
  - R-69 MCP avec élévation requise.

### Lot C : réseau, coffre de secrets, variables de volume
Développeur, effort `high` pour `variables.rs`.
- **Fichiers possédés** : `reseau.rs`, `volumes.rs`, `secrets.rs` (persistance), `variables.rs`, `crates/syncrust-cli/src/secret.rs`, `outils_secrets.rs`, `tests/v03_variables_volumes.rs`, `tests/v03_coffre.rs`, `tests/v03_reseau_windows.rs`.
- **Contenu** :
  - **Coffre** `data\secrets\coffre.toml` :
    - entrées AES-256-GCM (données AAD = nom de l'entrée ; `utilisateur\0mot_de_passe`), nonce aléatoire, encodage hexadécimal (pas de dépendance base64) ;
    - clé : `data\secrets\coffre.cle` (32 octets aléatoires), ou Argon2id à partir de `SYNCRUST_MOT_DE_PASSE_MAITRE` ou d'une saisie ;
    - écriture atomique (temporaire puis renommage).
  - **CLI** : `syncrust secret definir <nom> --utilisateur <u>` (saisie sans écho via rpassword, ou entrée standard), `lister`, `supprimer`.
  - **Réseau** :
    - algorithme de spec C §2.3 (sauf la fermeture d'une connexion existante : voir §3.1, jamais fermée) avec trait `Connecteur` (impl Windows WNet*, faux pour les tests) ;
    - messages par code : 1326 refus d'identifiants ; 1219 « connexion existante avec un autre utilisateur ; utilisez \\\\IP\\partage » ; 53/67 chemin introuvable.
  - **Volumes** :
    - énumération FindFirstVolumeW/FindNextVolumeW + GetVolumePathNamesForVolumeNameW + GetVolumeInformationW ;
    - variables `LABEL=x` → `E:\`, `LABELVOL=x` → `\\?\Volume{…}\`, `SERIAL=x`, `SERIALVOL=x`, `LABELOF=E:`, `SERIALOF=E:`, `DISKLABEL`, `DISKSERIAL` (seconde passe, d'après le lecteur en tête de la chaîne développée), `IGNORE_ERR` ;
    - série au format `1234-ABCD`, accepté aussi sans tiret ni casse ;
    - espaces permis **seulement** après ces préfixes : `50% de 100%` reste inchangé ;
    - une seule valeur de recherche par chaîne ; doublon refusé sauf `%IGNORE_ERR%` ; volume introuvable refusé ; erreurs remontées par `developper_verifie` ;
    - `HWSERIAL` reporté.
  - **Outils MCP** : `syncrust_secret_definir`, `syncrust_secret_lister`, `syncrust_secret_supprimer` (coffre confiné) ; `--racine-reseau`.
- **Critères d'acceptation** :
  - [ ] Le texte du mot de passe est absent des octets de `coffre.toml`, du journal, du rapport et de la sortie MCP.
  - [ ] Le coffre fonctionne encore après copie de `data\` ailleurs (mode fichier-clé).
  - [ ] Mauvais mot de passe maître : erreur claire.
  - [ ] Secret introuvable : erreur avant toute action.
  - [ ] Faux connecteur : chaque branche de l'algorithme (réutilisation, identifiant d'abord, repli, interdiction de l'identité courante) ; déconnexion seulement des connexions créées ici.
  - [ ] CI : connexion UNC avec identifiants réussie, puis plus aucune connexion après l'exécution.
  - [ ] Volumes : table de tests sur des listes factices ; en CI, `%LABEL=<étiquette de C:>%` donne `C:\`.
  - [ ] `SYNCRUST_MOT_DE_PASSE_MAITRE` absent de l'environnement des programmes.
- **Recette** :
  - R-70 `%LABEL=…%` (CLI via programme « avant » ou utilisateur) ;
  - R-71 doublon d'étiquette refusé ;
  - R-72 UNC avec identifiants (partage local) ;
  - R-73 mauvais mot de passe, message sans fuite ;
  - R-74 coffre portable ;
  - R-75 secret introuvable.

### Lot D : compression et chiffrement
Développeur, effort `high`.
- **Fichiers possédés** : `compression/*`, corps d'`executer_vers_emplacement` (`emplacement.rs`), `outils_zip.rs`, `tests/v03_compression.rs`, `tests/stdio_v03_zip.rs`.
- **Contenu** :
  - zip 7.3 avec Deflate 0 à 9 ; niveau 0 et extensions `non_compresses` : méthode Stored ;
  - AES-256 `with_aes_encryption(AesMode::Aes256, …)` ; noms UTF-8 (drapeau posé par le crate) ;
  - `large_file(true)` si la taille dépasse 4 Gio moins 64 Mio ; ZIP64 du répertoire central automatique ;
  - **Horodatage** : DOS (heure locale, 2 s) + champ supplémentaire NTFS 0x000A (FILETIME 64 bits) + 0x5455 (UT, s'il est dans la plage). Lecture dans l'ordre 0x000A, 0x5455, DOS ; écriture par `add_extra_data` si aucune API dédiée.
  - **Scan d'archive** : `by_index_raw` (taille et date sans mot de passe).
  - **`par_fichier`** : temporaire puis renommage par fichier ; versions dans `$SRV$` grâce à `versions.rs`.
  - **`unique`** : reconstruction du §3.1.
  - `copie.verifier` : relecture et déchiffrement de l'entrée écrite.
  - **À vérifier dans la documentation 7.3.0** : `raw_copy_file`, `by_index_raw`, `extra_data_fields`, `add_extra_data`, `set_comment`.
  - **Outil MCP** : `syncrust_lister_zip {chemin, mot_de_passe_secret?, verifier?}`.
- **Critères d'acceptation** :
  - [ ] `par_fichier` : `a.txt` donne `a.txt.zip` avec une entrée ; 2e passage vide ; fichier modifié remplacé ; le miroir supprime un `.zip` orphelin marqué ; `.zip` étranger et fichier non `.zip` intacts et signalés.
  - [ ] `unique` : 2e passage sans réécriture (date d'archive inchangée) ; panne simulée pendant la reconstruction, ancienne archive intacte ; entrée dont la relecture échoue, ancienne version gardée ; entrées AES inchangées recopiées brutes.
  - [ ] Relecture avec le bon mot de passe : contenu identique ; mauvais mot de passe : erreur.
  - [ ] Plus de 65 535 entrées (test en mémoire) : ZIP64 relu correctement.
  - [ ] Dates relues à la tolérance près ; repli DOS testé.
  - [ ] Garde-fou en miroir (source vidée) : abandon.
  - [ ] Simulation sans écriture.
  - [ ] Refus de cohérence (synchro, versions + unique…).
- **Recette** :
  - R-76 par fichier ;
  - R-77 unique + 2e passage ;
  - R-78 AES (ouverture par l'utilisateur avec un outil d'archives tiers, ex. 7-Zip) ;
  - R-79 le miroir unique retire une entrée ;
  - R-80 zip étranger intact ;
  - R-81 refus synchro + compression.

---

## 6. Ordre et dépendances
1. **Lot 0**, fusionné sur `v0.3`, CI verte.
2. **A, B, C et D en parallèle** (worktrees). Les fichiers possédés sont disjoints. Les seuls partages sont `Cargo.toml` et `Cargo.lock`, déjà réglés par le Lot 0. Une dépendance oubliée se signale à l'Orchestrateur.
3. **Dépendances fonctionnelles sans blocage** :
   - D a besoin du coffre de C seulement en réel ; ses tests utilisent `Coffre::en_memoire` ;
   - A et B utilisent `privileges.rs` (Lot 0) ;
   - D lit les sources via `LecteurSource` (bouchon du Lot 0, enrichi par B).
4. **Ordre de fusion conseillé** : B, puis D, puis C, puis A (le plus sensible : scan et plan, relu en dernier sur une base stable).
5. Recette MCP après fusion des quatre lots (le chiffrement par MCP exige l'outil de secrets de C).

---

## 7. Ce qu'on ne peut pas tester sans Windows, et la couverture CI

| Sujet | Risque | Couverture |
|---|---|---|
| FFI Windows (ACL, points d'analyse, WNet, volumes) | erreurs de compilation et d'exécution découvertes tard | `cargo check/clippy --target x86_64-pc-windows-msvc` dans le conteneur ; tests `#[cfg(windows)]` sur `windows-latest` (administrateur, UAC désactivé : jonctions, liens symboliques, ACL avec SID connus `*S-1-5-32-545`, propriétaire, liens physiques, volume C:, `cmd`, verrou maintenu par `share_mode(0)` dans un thread) |
| VSS (vtable faite main) | plantage si l'ordre est faux ; service VSS du runner | test `#[ignore]` lancé par l'étape `cargo test -p syncrust-core --test v03_vss_windows -- --include-ignored` avec `SYNCRUST_CI_ADMIN=1`, en `continue-on-error` jusqu'à 3 passages verts, puis bloquant. Le test vérifie qu'il ne reste aucun instantané |
| Partage SMB avec identifiants | authentification en boucle locale incertaine | étape PowerShell : `net user sr_test <guid> /add`, dossier + `icacls`, `New-SmbShare -Name sr_test -FullAccess sr_test,runneradmin`, variables `SYNCRUST_TEST_UNC=\\127.0.0.1\sr_test` (adresse IP pour éviter l'erreur 1219 face à `localhost`), utilisateur et mot de passe transmis par `$GITHUB_ENV`, test `#[ignore]` ; `continue-on-error` au départ. Repli : R-72 par l'utilisateur |
| Invite UAC | aucune automatisation possible (UAC désactivé en CI) | R-68 par l'utilisateur ; `decider` testé de façon pure |
| Utilisateur non élevé | le runner est toujours élevé | tests purs ; recette MCP (serveur non élevé) pour les messages |
| Liens symboliques sans privilège | dépend du mode développeur | message clair testé par injection ; note de recette |
| Compatibilité ZIP avec des outils tiers | interopérabilité | R-78 par l'utilisateur |
| Doublons d'étiquette de volume | impossible à créer en CI | tests purs |

Règle des tests réservés à l'administrateur : s'ils ne sont pas élevés et que `SYNCRUST_CI_ADMIN` est absent, ils passent avec un `eprintln!("ignoré : non élevé")`. Si la variable est présente, ils exigent l'élévation.

---

## 8. Décisions à faire trancher par l'utilisateur

1. **Où et comment protéger les mots de passe enregistrés** (accès au partage réseau, mot de passe d'archive).
   - *Recommandation* : un coffre chiffré dans `data\secrets\`, déverrouillé par un fichier-clé rangé à côté. SyncRust reste portable, et les tâches planifiées tournent sans saisie. Mais quelqu'un qui copie tout le dossier `data\` obtient aussi les mots de passe.
   - Option en plus : un mot de passe maître. Il protège contre une copie volée, mais il faut le donner à chaque exécution (variable d'environnement ou saisie).
   - Le chiffrement lié au compte Windows (DPAPI) n'est pas portable. Je propose de le reporter en v0.5, comme option pour les tâches planifiées.
2. **Le type d'instantané VSS.**
   - *Recommandation* : un instantané temporaire, sans writers, que Windows supprime tout seul à la fin, même si SyncRust plante. C'est différent du contexte « accessible client » décrit comme défaut dans la spec : cet instantané-là est permanent, il faut le supprimer soi-même, il peut rester orphelin et il peut faire disparaître d'anciens points de restauration.
   - Le code VSS est à écrire nous-mêmes : il n'existe pas de crate fiable pour ça.
3. **La version minimale de Rust (MSRV).**
   - *Recommandation* : garder 1.85 pour la v0.3, avec `zip` bloqué en 7.3.x, la dernière version compatible. Elle couvre déjà Deflate, AES et ZIP64.
   - Les versions 7.4 et suivantes de `zip` exigent Rust 1.88. On réévaluera en v0.4 : les crates FTP/SFTP pousseront sans doute à 1.88.
4. **Deux nouvelles options facultatives du serveur MCP, pour la recette.**
   - `--autoriser-vss` (instantanés ; demande en plus un serveur lancé en administrateur) et `--racine-reseau \\hote\partage` (autorise des chemins réseau).
   - Pour la seconde, l'utilisateur doit créer une seule fois un partage local et un compte local de test.
   - *Recommandation* : oui. Sinon, la recette de ces deux sujets reste entièrement manuelle.

---

## 9. Observations diverses
- Mettre à jour `docs/ARCHITECTURE.md` (§1.3, invariants du §3, schéma du §2), le README (outils MCP, sous-commande `secret`, options du serveur) et la recette (`tests_v0.3.0.json` vers `RECETTE_v0.3.0.html`).
- `syncrust-mcp` reste non élevé en usage normal. Les tests VSS et UAC relèvent donc de la CLI ou de la CI.
- Dans la documentation du dépôt, écrire « AES-256 (format AE-2) » sans nom de marque, et utiliser le marqueur `syncrust.scan`.
- **À retenir pour la mémoire** (constaté dans le dépôt, pas dit par l'utilisateur) : le travail courant est sur la branche locale `v0.2`, `main` local est périmé, et AGENTS.md n'est que sur la branche `docs/agents`.


## 10. Décisions de l'utilisateur (07/12/2026)

1. **Secrets** : les deux modes, au choix par profil. Par défaut, coffre chiffré dans `data\secrets\` déverrouillé par un fichier-clé à côté ; en option par profil, mot de passe maître (variable d'environnement ou saisie). DPAPI reporté.
2. **VSS** : instantané temporaire sans writers, supprimé automatiquement par Windows à la fin (même en cas de plantage).
3. **MSRV** : passage à **Rust 1.88** (au lieu de 1.85). `zip` : dernière version compatible 1.88 (série < 9.8, qui exige 1.89), sans la fonctionnalité `deflate` complète si elle tire une dépendance > 1.88 ; vérifier chaque dépendance avec `cargo +1.88 check`. Mettre à jour `rust-version`, la CI (job MSRV) et AGENTS.md.
4. **MCP** : ajout des options `--autoriser-vss` et `--racine-reseau \\hote\partage` (désactivées par défaut).

## 11. Environnement constaté
- La cible `x86_64-pc-windows-msvc` ne peut pas être installée dans le conteneur (téléchargement refusé par le proxy) : le code `cfg(windows)` n'est vérifié que par la CI. Une PR brouillon `v0.3` → `main` est ouverte tôt pour que la CI tourne à chaque poussée.
