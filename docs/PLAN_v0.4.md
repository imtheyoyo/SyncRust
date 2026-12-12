# Plan d'architecture SyncRust v0.4 « Emplacements distants FTP, FTPS et SFTP »

## 0. Constats préalables

- **Dépôt** : branche `v0.4`, issue de `main` (v0.3.0 publiée, 6d36cff). Arbre propre. Le workspace compte 3 crates et 133 paquets dans `Cargo.lock`.
- **Toolchain du conteneur** : seule la stable (1.97) est installée. `rustup toolchain install 1.88` est refusé par le proxy (static.rust-lang.org). La MSRV n'est donc vérifiée ici que par le **résolveur 3** (champ `rust-version` de chaque crate), puis par la tâche MSRV de la CI.
- **Essais jetables faits hors dépôt** (`/tmp/essai_v04`, `/tmp/ws_v04`, rien n'est versionné) :
  - **FTPS** (suppaftp 13.1 synchrone + rustls/ring) contre un serveur pyftpdlib local avec un certificat auto-signé produit par rcgen : TLS explicite, mode passif ET actif, épinglage SHA-256 par vérificateur rustls maison (une empreinte fausse est refusée dès `AUTH TLS`), `OPTS UTF8 ON`, noms accentués, envoi interrompu puis repris par `SIZE` + `APPE`, téléchargement repris par `REST` + `RETR`, `MFMT` puis `MDTM` (date relue exacte), `MLSD`, renommage du temporaire. **Tout passe.**
  - **SFTP** (russh + russh-sftp) : serveur russh + gestionnaire russh-sftp **dans le même processus**, client derrière une API synchrone (`Runtime::block_on`). Empreinte de clé d'hôte SHA-256 contrôlée (une empreinte fausse est refusée), clé privée ed25519 **chiffrée au format OpenSSH** relue avec sa phrase de passe (mauvaise phrase refusée), authentification par clé, écriture et lecture à une position donnée (reprise), `SETSTAT` de la date relu par `STAT`, renommage. **Tout passe**, avec russh 0.63.1 puis 0.66.1.
  - **Intégration au vrai workspace** (copie dans `/tmp/ws_v04`) : `cargo check --workspace` vert. Le verrou passe de 133 à 305 paquets. Pour la cible `x86_64-pc-windows-msvc` : ni OpenSSL, ni aws-lc, ni cmake, ni NASM. Le seul code C est `ring` (compilé par `cc` avec MSVC, sans bibliothèque système). `windows-sys` 0.61 est partagé avec la v0.3.
  - **Taille** : binaire de test contenant clients **et** serveurs, en release (LTO, strip), 6,7 Mo sous Linux. Estimation pour `syncrust.exe` (clients seuls) : **+3 à +5 Mo**.
- **Fait important (vérifié en ligne, 11/12/2026)** : russh a reçu en 2026 une série d'avis de sécurité. Exemples : CVE-2026-102821 (mémoire non bornée, corrigée en **0.63.2**), CVE-2026-128087 (rappel `kex_done` avant le contrôle de la clé d'hôte, côté client, corrigée en **0.65.1**), plus d'autres DoS côté client et côté serveur corrigés après 0.64.1. Or **toutes les versions corrigées (≥ 0.63.2) exigent Rust 1.89**. La dernière version compatible 1.88 est la 0.63.1, qui est vulnérable. **Voir le point ouvert P1** : passer la MSRV à 1.89.
- **rustls 0.23.48+** déclare `rustls::crypto::ring::default_provider()` obsolète (« no support for post-quantum algorithms »). Avec `-D warnings`, l'appel casserait clippy. On construit donc le fournisseur explicitement, ou on pose un `#[allow(deprecated)]` justifié en un seul endroit (`tls.rs`). Voir R8.
- **Spécifications** : l'outil Projects n'est pas disponible dans cette session. Le plan s'appuie sur les décisions de l'utilisateur du 11/12/2026 (transmises par l'Orchestrateur), sur le code et sur ARCHITECTURE.md. La spec C (emplacements) est à relire par l'Orchestrateur, pour vérifier qu'aucune règle observée sur l'original ne contredit le §4 (dates) ou le §5 (remplacement).

---

## 1. Architecture

### 1.1 Principes

1. **Le chemin disque → disque reste intact.** Un profil dont les deux côtés sont locaux passe exactement par le code v0.3 (`executer_session`, `executer_vers_emplacement` pour le ZIP). La v0.4 ajoute une **branche** du moteur, empruntée seulement si un côté au moins est distant. La non-régression v0.3 est donc prouvée par les tests existants, inchangés.
2. **Un exécuteur générique entre deux emplacements.** Dès qu'un côté est distant, les deux côtés sont vus à travers le trait `Emplacement` : un `EmplacementLocal` (adaptateur du disque) et un emplacement FTP ou SFTP. Le moteur générique ne parle qu'au trait. Il est donc testé à fond sous Linux avec un emplacement **en mémoire, avec injection de pannes**, sans réseau.
3. **Un cœur synchrone, sans réseau.** `syncrust-core` ne dépend ni de tokio, ni de rustls, ni de russh. Les protocoles vivent dans un nouveau crate, `syncrust-distant`, branché par **injection** (`OptionsLancement::distant`, trait `FabriqueDistant`). La CLI et le MCP injectent la fabrique réelle ; les tests du cœur injectent la fabrique en mémoire. L'asynchrone (tokio, pour SFTP seulement) reste enfermé dans `syncrust-distant::sftp`, derrière des appels `block_on` sur un runtime `current_thread` propre à chaque connexion.
4. **Une seule écriture du schéma.** Comme en v0.3, le lot 0 fige les types partagés : profil, trait, `Entree`, `Rapport`, `Erreur`, `OptionsLancement`, confinement MCP. Les lots suivants ne touchent plus aux types partagés.
5. **L'emplacement est maître de son protocole, l'exécuteur maître des décisions.** Reconnexion, réessais, reprise d'un transfert coupé, écriture atomique (temporaire puis renommage) et pose de date sont internes à chaque emplacement. Ce qu'il faut copier, supprimer ou mettre en version, le nom de la version, la purge et l'état de base relèvent de l'exécuteur et du plan.

### 1.2 Crates

| Crate | Rôle | Nouveau |
|---|---|---|
| `syncrust-core` | moteur ; trait `Emplacement` étendu ; analyse d'URL ; exécuteur générique ; `EmplacementLocal` ; emplacement en mémoire (tests) ; table des dates ; registre de reprise ; format des hôtes connus | modifié |
| `syncrust-distant` | clients FTP/FTPS (suppaftp synchrone) et SFTP (russh, russh-sftp, tokio) ; vérificateur TLS (plateforme ou épinglage) ; `Fabrique` qui implémente `FabriqueDistant` | **oui** |
| `syncrust-serveurs-test` | serveurs FTP/FTPS (explicite et implicite) et SFTP de test, sur 127.0.0.1 seulement, racine confinée, pannes injectables. Utilisé par les tests d'intégration et par `syncrust-mcp`, **jamais par `syncrust-cli`** (contrôle CI) | **oui** (`publish = false`) |
| `syncrust-cli` | injecte `syncrust_distant::Fabrique` ; sous-commande `hote` | modifié |
| `syncrust-mcp` | injecte la fabrique ; option `--serveurs-test` et outils des serveurs ; `--hote-distant` ; confinement des URL | modifié |

### 1.3 Modules

| Module | Rôle | Lot |
|---|---|---|
| `core/src/distant/mod.rs` | `Protocole`, `CibleDistante`, `Racine`, `CoteProfil`, `FabriqueDistant`, `ContexteDistant`, `analyser_url` (pur, complet dès le lot 0) | 0 |
| `core/src/distant/memoire.rs` | `EmplacementMemoire` : arborescence en mémoire, capacités réglables, pannes injectables (coupure après N octets, renommage écrasant refusé, dates non posables, erreur fatale) | 0 |
| `core/src/distant/hotes_connus.rs` | fichier `hotes_connus` : lecture, écriture atomique, recherche ; décision pure `decider_cle_hote` | 0 |
| `core/src/distant/scan.rs` | `parcourir_arborescence` : parcours générique fondé sur `lister_dossier`, avec filtres, tailles, noms réservés, collisions de casse, noms invalides, liens ignorés | A |
| `core/src/distant/dates.rs` | table des dates (`<nom>.dates_distantes.json`) et substitution | A |
| `core/src/plan.rs`, `comparaison.rs`, `etat.rs` | comparaison de contenu injectable ; règles `date_approx` ; état calculé depuis des cartes | A |
| `core/src/distant/executer.rs` | `executer_entre_emplacements` : copies dans les deux sens, dossiers, suppressions, versions, vérification, `max_erreurs`, perte de connexion | B |
| `core/src/distant/local.rs` | `EmplacementLocal` (disque : `LecteurSource`, temporaire, refus des liens, lecture seule, versions locales) | B |
| `core/src/distant/reprise.rs` | registre de reprise inter-exécutions (`<nom>.reprise.json`) et décision pure `decider_reprise` | B |
| `core/src/versions.rs` | séparation en partie pure (nom, dossier relatif, choix des versions à purger) et partie disque (inchangée) | B |
| `distant/src/ftp/*.rs` | connexion, FEAT, liste MLSD/LIST, dates MDTM/MFMT, transferts, reprise, renommage | C |
| `distant/src/tls.rs` | `ClientConfig` rustls : vérificateur de la plateforme, ou épinglage SHA-256 | C |
| `distant/src/sftp/*.rs` | runtime, authentification, clé d'hôte, lecture et écriture en pipeline, `SETSTAT`, `posix-rename@openssh.com` | D |
| `serveurs-test/src/{ftp,sftp,comptes,pannes}.rs` | serveurs de test | E |
| `mcp/src/outils_serveurs_test.rs` | outils des serveurs de test | E |
| `mcp/src/outils_distant.rs`, `cli/src/hote.rs` | hôtes connus (lister, oublier, vérifier) ; options distantes de `syncrust_creer_profil` | F |

### 1.4 Enchaînement v0.4 (`moteur::lancer_avec_options`)

Les étapes 1 à 4 sont inchangées. Ensuite, si `Profil::est_distant()` est vrai :

```
 1. journal « Début »
 2. variables, cohérence du profil (règles v0.4 du §3.4), autorisations du contexte :
    fabrique présente, hôtes autorisés (MCP), secrets cités présents
 3. élévation ; 4. programme « avant » ; connexions réseau UNC (côté local seulement)
 5. OUVERTURE DES EMPLACEMENTS DISTANTS : connexion, TLS ou clé d'hôte (TOFU,
    épinglage), authentification. Échec ⇒ Err avant le scan, journal écrit, code 2
 6. contrôles des côtés locaux (existence de la gauche locale, distincts) ;
    deux URL distantes de même hôte, port et chemin (ou imbriqués) refusées ;
    création de la racine droite (locale : create_dir_all ; distante : mkdir -p),
    jamais en simulation (une racine distante absente se liste vide)
 7. VSS (côté local lu seulement) ; sécurité NTFS : refusée avec un côté distant
 8. scan : chaque côté par Emplacement::lister (local : scan v0.3 ; distant :
    parcourir_arborescence), puis substitution des dates (table), combiner_scans
 9. plan (comparaison de contenu injectable) ; garde-fous (inchangés)
10. exécution : executer_entre_emplacements(gauche, droite)
11. synchro : état de base recalculé par une nouvelle liste des deux emplacements ;
    table des dates et registre de reprise enregistrés (exécution réelle seulement)
12. libération des instantanés ; programme « après »
13. fermeture des emplacements distants (Drop), puis des connexions UNC
14. journal sous un nom unique
```

`calculer_plan` suit les étapes 2, 5, 8 et 9. Il n'écrit rien : pas de TOFU mémorisé, pas de table, pas de registre, pas de création de racine.

### 1.5 Le trait `Emplacement` étendu

Le trait v0.3 garde toutes ses méthodes. On ajoute des méthodes **avec implémentation par défaut** (« non pris en charge »), si bien que `ZipParFichier` et `ZipUnique` restent valides. Seul changement de signature : `ecrire_fichier` reçoit une `&mut dyn Source` (un `Read` repositionnable ; le ZIP s'en sert comme d'un `Read`) et des `OptionsEcriture` (qu'il ignore). Détail au §8.

Répartition des responsabilités :

| Sujet | Emplacement | Exécuteur générique |
|---|---|---|
| Connexion, réessais, reconnexion transparente | ✔ | — |
| Reprise d'un transfert coupé dans l'exécution | ✔ (position confirmée, `Source::repositionner`) | — |
| Reprise d'une exécution précédente | contrôle de recouvrement | autorisation selon le registre |
| Écriture atomique (temporaire, mise de côté, renommage) | ✔ | — |
| Nom et dossier de la version | — | ✔ (versions.rs, partie pure) |
| Déplacer l'ancien contenu vers la version | ✔ (au bon moment, cf. §5.1) | — |
| Purge des versions | — | ✔ (`lister_dossier` + `supprimer`) |
| Pose de la date et contrôle par relecture | ✔ | table des dates si non posée |
| Vérification après copie (hachage) | lecture | ✔ |

### 1.6 Ce qui reste local

Restent toujours sur la machine : journal ; coffre de secrets ; état de base (`<nom>.etat.json`) ; table des dates (`<nom>.dates_distantes.json`) et registre de reprise (`<nom>.reprise.json`), tous deux **à côté de l'état** (`dossier_etat` ou dossier du profil) ; `hotes_connus` dans `data\` (MCP : `<racine>\data\`) ; compteur `%AUTOINC%`. Les **versions** `$SRV$`, elles, sont rangées **du côté versionné**, donc sur le serveur si ce côté est distant (même format de nom, purge identique ; l'attribut « caché » ne s'y applique pas).

---

## 2. Dépendances

### 2.1 Choix et versions exactes (vérifiées par `cargo info` et par l'essai)

| Crate | Version | Licence | MSRV déclarée | Utilisé par | Justification |
|---|---|---|---|---|---|
| `suppaftp` | `13.1.0`, `default-features = false`, `features = ["rustls-ring", "deprecated"]` | MIT OR Apache-2.0 | 1.88 | distant | Client FTP/FTPS **synchrone** (aucun async pour FTP). Couvre passif, actif (`active_mode`), EPSV/EPRT, `REST` (`resume_transfer`), `APPE`, `SIZE`, `MDTM`, `MLSD`/`MLST`, `FEAT`, `OPTS`, `custom_command` (MFMT, SITE), flux en lecture et en écriture (`retr_as_stream`, `put_with_stream`), encodage réglable (trait `Encoding`, Latin-1 possible). La fonction `deprecated` n'expose que `connect_secure_implicit_with_stream` (FTPS implicite). |
| `russh` | `=0.66.1` (si P1 accepté), `default-features = false`, `features = ["ring", "flate2", "cipher-aes-ctr", "cipher-aes-gcm", "kex-ecdh", "kex-dh", "key-ecdsa", "key-rsa", "key-encryption", "hash-sha1"]` | Apache-2.0 | **1.89** | distant, serveurs-test | Seule pile SSH en Rust pur mûre (client **et** serveur). Clés OpenSSH ed25519, RSA, ECDSA, chiffrées ou non, et PuTTY `.ppk`, via `russh::keys` (ssh-key 0.7, fonction `encryption`). La fonction par défaut `aws-lc-rs` est **désactivée** : elle demanderait cmake et NASM sous Windows. Repli si P1 est refusé : `=0.63.1` (MSRV 1.85), vulnérable (§0). |
| `russh-sftp` | `2.4.0` (exigence `"2.1"`, résolue en 2.4.0) | Apache-2.0 | — (compile en 1.88) | distant, serveurs-test | Client SFTP v3 (`RawSftpSession` : `open`, `read` et `write` à une position, `fstat`/`setstat`/`fsetstat`, `rename`, `extended` pour `posix-rename@openssh.com`, `opendir`/`readdir`, `lstat`) et trait serveur (`russh_sftp::server::Handler`) pour le serveur de test. La 4.0 n'apporte rien d'utile ici ; à réévaluer. |
| `tokio` | `1.47` minimum (1.54.1 résolue), `default-features = false`, `features = ["rt", "net", "time", "sync", "io-util"]` (+ `macros` pour serveurs-test) | MIT | 1.85 | distant (sftp), serveurs-test | Exigé par russh. Runtime `current_thread`, un par connexion SFTP ; jamais dans `syncrust-core`. |
| `rustls` | `0.23` (0.23.49 résolue), `default-features = false`, `features = ["ring", "std", "tls12", "logging"]` | Apache-2.0 OR ISC OR MIT | 1.71 | distant, serveurs-test | TLS en Rust pur. TLS 1.2 indispensable : beaucoup de serveurs FTP n'ont pas TLS 1.3. |
| `rustls-platform-verifier` | `0.7.1` | MIT OR Apache-2.0 | 1.85 | distant | Validation « normale » par le magasin de certificats de **Windows** (racines d'entreprise, révocation par le système). Utilise `windows-sys` 0.61, déjà dans le verrou. Préféré à `webpki-roots` (racines figées dans l'exe, sans les racines d'entreprise). |
| `sha2` | `0.11` (0.11.3) | MIT OR Apache-2.0 | 1.88 | distant, serveurs-test | Empreinte SHA-256 du certificat. Même version que celle tirée par russh 0.66 : pas de doublon. |
| `rcgen` | `0.14.12`, `default-features = false`, `features = ["crypto", "ring", "pem"]` | MIT OR Apache-2.0 | 1.88 | **serveurs-test seulement** | Certificat auto-signé de test (`localhost`, `127.0.0.1`). Jamais dans `syncrust.exe`. |
| `blake3`, `zeroize`, `serde`, `serde_json` | existants | — | — | core | Hachage de vérification ; effacement des phrases de passe. |

**Écartés** :
- `ssh2` / `libssh2-sys` : C, et OpenSSL ou WinCNG.
- `native-tls` : schannel. Comportements différents selon les machines, et pas d'épinglage simple.
- `aws-lc-rs` : cmake et NASM sous Windows.
- `libunftp` comme serveur de test : vérifié dans ses sources, il n'a **ni MFMT ni FTPS implicite**, et injecter des pannes au milieu d'un transfert y est malaisé. On écrit donc un serveur FTP minimal maison (§7).
- `url` : tire idna et d'autres crates pour un besoin minime. L'analyseur d'URL est écrit à la main, pur et testé.
- `ssh-key` en dépendance directe : on passe par la réexportation `russh::keys`, sinon deux versions coexistent (0.6 et 0.7-rc).

### 2.2 Impact

- **MSRV** : 1.89 si P1 est accepté. À mettre à jour : `rust-version` du workspace, la tâche CI `MSRV` (`rustup toolchain install 1.89` puis `cargo +1.89 check`), AGENTS.md (§5 et §2.1), README. `zip` peut rester en `~9.7.3` (la 9.8 accepterait 1.89, sans besoin).
- **Cargo.lock** : environ **+170 paquets** (133 → 305 mesuré, Windows compris). Écrit **une seule fois par le lot 0** ; les lots A à F n'y touchent plus (une dépendance oubliée se signale à l'Orchestrateur).
- **CI** : compilation à froid plus longue d'environ 2 à 3 min (ring, russh). `Swatinem/rust-cache` amortit ensuite. Étapes ajoutées au §11.3.
- **Taille** : `syncrust.exe` +3 à +5 Mo. `syncrust-mcp.exe` +5 à +7 Mo (serveurs compris). Taille affichée par une étape CI, à suivre.
- **Licences** : toutes permissives (MIT, Apache-2.0, ISC, BSD-2/3, Zlib, CDLA-Permissive-2.0 pour les racines webpki tirées indirectement, `Apache-2.0 AND ISC` pour ring). Compatibles avec la licence MIT du projet. Ajouter `cargo deny check licenses advisories` en CI (R10).

---

## 3. Schéma du profil v0.4

### 3.1 Choix : une URL dans `gauche` / `droite`, des options dans `[distant.gauche]` / `[distant.droite]`

```toml
droite = "sftp://nas.local:22/srv/sauvegardes/photos"
```

**Pourquoi** :
- Un seul champ dit **où** sont les données, comme pour un chemin local ou UNC. Les variables `%NOM%` s'y développent déjà (`developper_profil_verifie`).
- L'interface Tauri affichera la même chose.
- Les sections ne portent que des options facultatives : un profil distant minimal tient en deux lignes (`droite` et `identifiant`).

L'autre forme, `droite = "/srv/x"` accompagné de `[distant.droite] hote = …`, est écartée : `/srv/x` serait lu comme un chemin **local** par tout code qui ignore la section, d'où un risque d'écriture locale par erreur.

**Champ `gauche`/`droite`** : il garde le type `PathBuf`, pour la compatibilité de sérialisation et un diff minimal. `Profil::racine(CoteProfil) -> Result<Racine>` le classe :
- commence par `ftp://`, `ftpes://`, `ftps://` ou `sftp://` (casse indifférente) : `Racine::Distante(CibleDistante)` ;
- commence par `<lettres>://` d'un autre protocole (`http://`, `smb://`, `webdav://`…) : **refus** « protocole non pris en charge ». Sinon ce texte deviendrait un chemin local relatif `http:` ;
- sinon : `Racine::Locale(PathBuf)`. C'est le comportement v0.3.

**Grammaire de l'URL** : `protocole://hote[:port]/chemin`.
- `hote` : nom, IPv4 ou `[IPv6]`.
- `port` : défaut 21 (`ftp`, `ftpes`), 990 (`ftps`), 22 (`sftp`).
- **Protocoles** (convention FileZilla, point P2) :

  | Protocole | Signification |
  |---|---|
  | `ftp://` | FTP en clair |
  | `ftpes://` | FTP + TLS explicite (`AUTH TLS`) |
  | `ftps://` | FTP + TLS implicite |
  | `sftp://` | SSH |

- **Chemin** : absolu (`/srv/x`), ou relatif au dossier de connexion s'il commence par `/~/` (`sftp://nas/~/sauvegardes`). Encodage pourcent UTF-8 accepté (`%20`) ; caractères bruts acceptés aussi (chaîne TOML). La barre finale est ignorée.
- **Refusés** (au chargement, en CLI comme en MCP) :
  - toute partie utilisateur (`user@`, `user:mdp@`), avec le message « identifiants interdits dans l'URL : utilisez [distant.droite] identifiant » ; le mot de passe n'est jamais recopié dans le message ;
  - les composants `.` et `..` ;
  - `?`, `#`, `\`, les caractères de contrôle, un octet NUL ;
  - un port 0 ou supérieur à 65 535 ;
  - un hôte vide.

### 3.2 Options `[distant.gauche]` / `[distant.droite]`

Toutes facultatives (`#[serde(default)]`), non réécrites quand elles valent leur défaut. Une section présente pour un côté **local** est refusée par `verifier_coherence`.

| Clé | Défaut | Protocoles | Rôle |
|---|---|---|---|
| `identifiant` | `""` | tous | **Nom** d'une entrée du coffre : utilisateur et mot de passe (le mot de passe peut être vide pour une authentification par clé seule). Vide : FTP anonyme (`anonymous`) ; SFTP refusé. |
| `cle_privee` | absent | sftp | Chemin d'une clé privée OpenSSH (ed25519, RSA, ECDSA) ou PuTTY. Variables développées ; un chemin relatif s'entend comme `gauche`/`droite` (racine en MCP, confinée). |
| `phrase_cle` | `""` | sftp | **Nom** d'une entrée du coffre dont le mot de passe est la phrase de passe de la clé. Vide : clé non chiffrée. |
| `cle_hote` | `""` | sftp | Empreinte imposée (`SHA256:base64`, sortie d'`ssh-keygen -lf`). Présente : comparaison stricte, rien n'est mémorisé. |
| `premier_contact` | `memoriser` | sftp | `memoriser` (TOFU) ou `refuser` (hôte inconnu refusé tant qu'il n'est ni dans `hotes_connus` ni imposé). |
| `empreinte_certificat` | `""` | ftps, ftpes | SHA-256 du certificat serveur (hexadécimal, avec ou sans `:`, casse indifférente). Seul moyen d'accepter un certificat auto-signé. |
| `mode_ftp` | `passif` | ftp* | `passif` (EPSV, puis PASV) ou `actif` (PORT/EPRT, port choisi par le système ; voir P6). |
| `liste` | `auto` | ftp* | `auto` (MLSD si FEAT annonce MLST, sinon LIST), `mlsd`, `list`. |
| `mdtm_par_fichier` | `true` | ftp* | Avec LIST, date exacte de chaque fichier lue par MDTM (une commande par fichier). |
| `encodage` | `auto` | ftp* | `auto` (`OPTS UTF8 ON` si annoncé, noms en UTF-8), `utf8`, `latin1`. |
| `pose_date` | `auto` | ftp* | `auto` (MFMT si annoncé, sinon aucune), `mfmt`, `site_utime`, `aucune`. Jamais `MDTM` à deux arguments, qu'un serveur peut lire comme un nom de fichier. |
| `decalage_dates_s` | `0` | ftp* | Corrige un serveur qui donne l'heure locale au lieu d'UTC (MDTM, MLSD). |
| `delai_connexion_s` | `15` | tous | Délai de connexion et de négociation. |
| `delai_operation_s` | `60` | tous | Délai d'inactivité d'une commande ou d'un transfert. |
| `essais` | `3` | tous | Reconnexions et reprises après une coupure (0 = échec immédiat). |
| `pause_s` | `5` | tous | Pause entre deux reconnexions. |
| `reprise` | `true` | tous | Reprise des transferts coupés : dans l'exécution, et d'une exécution à l'autre (registre). |
| `reprise_seuil_mo` | `8` | tous | Taille minimale d'un fichier inscrit au registre de reprise inter-exécutions. |

### 3.3 Exemples

**Miroir vers un NAS en SFTP, par clé**
```toml
nom = "Photos vers NAS"
gauche = 'D:\Photos'
droite = "sftp://nas.local/srv/sauvegardes/photos"
mode = "miroir"

[versions]
droite = true
max_versions = 3

[distant.droite]
identifiant = "nas-sftp"            # utilisateur (le mot de passe peut rester vide)
cle_privee = 'D:\cles\id_ed25519'
phrase_cle = "nas-sftp-phrase"
```

**Sauvegarde depuis un FTP (gauche distante), TLS explicite avec certificat auto-signé**
```toml
nom = "Site web"
gauche = "ftpes://192.168.1.20/www"
droite = 'E:\Sauvegardes\www'
mode = "sauvegarde"

[distant.gauche]
identifiant = "ftp-site"
empreinte_certificat = "3A:9F:…:C2"
liste = "auto"
```

**Synchro entre deux serveurs** : `gauche = "ftps://a/x"`, `droite = "sftp://b/y"`. Le flux passe par la machine, sans fichier intermédiaire.

### 3.4 `Profil::verifier_coherence` : règles v0.4

Refus, avec un message clair :
- une section `distant.<côté>` pour un côté local ;
- `reseau.<côté>` pour un côté distant ;
- un protocole inconnu ou une URL invalide (§3.1) ;
- `compression` ≠ `aucune` avec un côté distant (ZIP distant reporté) ;
- `securite.copier` ou `securite.comparer` avec un côté distant ;
- `liens.fichiers` ou `liens.dossiers` = `copier_lien`, ou `liens_physiques`, avec un côté distant ;
- `suivre` pour un côté distant (`suivre` reste permis pour un côté **local** lu) ;
- `verrous.vss` ≠ `non` sans côté local lu (gauche distante en sauvegarde ou miroir ; deux côtés distants) ;
- `cle_privee`, `phrase_cle`, `cle_hote` ou `premier_contact` pour un côté FTP ;
- `empreinte_certificat`, `mode_ftp`, `liste`, `encodage`, `pose_date` ou `decalage_dates_s` pour un côté SFTP ;
- `empreinte_certificat` avec `ftp://` ;
- `cle_hote` mal formée ;
- `empreinte_certificat` qui ne fait pas 32 octets ;
- `identifiant` vide en SFTP.

### 3.5 Compatibilité

- Un profil v0.3 n'a ni URL ni `[distant]` : il est lu, réécrit et exécuté **à l'identique** (test d'aller-retour TOML et suite v0.3 inchangée).
- Un profil v0.4 lu par une v0.3 : `[distant]` devient un champ inconnu signalé ; l'URL est prise pour un chemin local relatif et refusée ensuite (gauche absente). On ne peut pas faire mieux, et c'est sans perte de données : rien n'est écrit tant que la gauche n'existe pas.

---

## 4. Dates à distance et stratégie de comparaison

### 4.1 Lecture des dates

| Source | Précision | Fiable ? |
|---|---|---|
| SFTP `stat`/`readdir` | seconde (UTC) | oui |
| FTP `MLSD` / `MLST` (`modify=`) | seconde, parfois milliseconde (UTC, RFC 3659) | oui, après `decalage_dates_s` |
| FTP `MDTM` | idem | oui, après `decalage_dates_s` |
| FTP `LIST` seul | minute (« MMM dd HH:MM ») ou jour (« MMM dd yyyy »), fuseau du serveur | **non** : `Entree::date_approx = true` |

### 4.2 Pose des dates

- **SFTP** : `fsetstat` sur le temporaire avant le renommage (repli : `setstat` après le renommage), `atime = mtime`. Le renommage conserve la date.
- **FTP** : `MFMT AAAAMMJJHHMMSS chemin` sur le temporaire avant le renommage (repli : après). `site_utime` si configuré. Sinon aucune pose.
- **Contrôle par relecture** : à la **première** pose de date de chaque exécution, l'emplacement relit la date (MDTM, MLST ou STAT). Un écart supérieur à `tolerance_s` déclare l'emplacement « ne sait pas poser les dates » pour le reste de l'exécution, avec un avertissement au journal (« le serveur n'a pas conservé la date posée (écart de N s) : comparaison par la table des dates »). Ce contrôle détecte aussi un serveur en heure locale (écart de ± k × 3600 s) et propose `decalage_dates_s`.
- Rapport : `dates_non_posees` compte les fichiers dont la date n'a pas pu être posée.

### 4.3 Table des dates (quand le serveur ne garde pas la date)

`<dossier_etat>/<nom>.dates_distantes.json` : `{côté, clé du chemin} → {taille, mtime_observé, mtime_référence}`.
- **Écriture** : après chaque fichier écrit côté distant dont la date relue (`mtime_observé`) diffère de la date voulue (`mtime_référence`, date du contenu source réellement lu) au-delà de la tolérance ; et après une adoption « identique présumé » (§4.4). Seulement en exécution réelle.
- **Substitution au scan** : pour une entrée distante dont la taille et le `mtime_observé` (à la précision de la liste près) correspondent exactement à une ligne de la table, `mtime` devient `mtime_référence` et `date_approx` passe à `false`. Si la taille ou la date observée change, le fichier a été modifié sur le serveur : on garde sa date observée, plus récente, et il est vu comme modifié.
- **Nettoyage** : les lignes dont le chemin n'existe plus sont retirées à l'enregistrement.
- **Absence d'emplacement d'état** (profil sans fichier ni `dossier_etat`) : pas de table, avertissement unique, et la règle `date_approx` s'applique à chaque passage.
- Elle couvre aussi les listes LIST à la minute : une fois le fichier écrit par SyncRust, sa date observée à la minute est connue.

### 4.4 Comparaison d'une entrée à date non fiable (`date_approx`)

Ce cas ne se présente qu'au **premier contact** avec des fichiers déjà présents sur un serveur qui ne garde pas les dates, ou listés par LIST seul.

| Situation | Règle |
|---|---|
| `methode_lente = true` | comparaison du contenu (hachage par lecture des deux côtés) |
| Tailles égales | **identique présumé**, ligne ajoutée à la table (point P4) |
| Tailles différentes, sauvegarde ou miroir | le côté source l'emporte (copie gauche → droite) |
| Tailles différentes, synchro | **conflit** « date distante non fiable », rien n'est écrasé |

L'état de base de synchro mémorise les dates **après** substitution : il reste cohérent d'un passage à l'autre.

---

## 5. Transferts : atomicité, versions, reprise, vérification

### 5.1 Écriture d'un fichier vers un emplacement distant (`ecrire_fichier`)

1. `<nom>.syncrust.tmp` (même dossier) est écrit, repris si autorisé (§5.3). Une coupure déclenche la reconnexion et la reprise à la position confirmée par `SIZE` (FTP) ou `fstat` (SFTP), au plus `essais` fois.
2. Contrôle de taille du temporaire (= octets lus de la source), puis date posée sur le temporaire.
3. Avec `OptionsEcriture::version` : renommage final → chemin de version (création de `$SRV$` si besoin). Sinon, si le final existe :
   - SFTP avec `posix-rename@openssh.com` annoncé : renommage écrasant atomique, fin ;
   - sinon : renommage final → `<nom>.ancien.syncrust.tmp` (la **mise de côté**).
4. Renommage temporaire → final. **En cas d'échec** : la version ou la mise de côté est remise à sa place, le temporaire supprimé, puis erreur. Si la remise en place échoue aussi : erreur qui dit où est l'ancien contenu.
5. Suppression de la mise de côté.

**Invariant** : le fichier final n'est jamais tronqué. À tout instant, l'ancien contenu est à sa place, dans `$SRV$` ou dans `<nom>.ancien.syncrust.tmp`.

**Restauration au démarrage** : le scan distant voit `X.ancien.syncrust.tmp` sans `X` ? Pour le plan, il le traite **comme `X`** (aucune suppression propagée en synchro, aucun « fichier manquant ») et le signale. En exécution réelle, l'exécuteur le **renomme en `X`** avant toute action sur `X` ; en simulation et pour `plan`, rien n'est fait. Si `X` existe aussi, la mise de côté est un reste, supprimé en exécution réelle seulement.

### 5.2 Écriture vers le disque local depuis un côté distant (`EmplacementLocal`)

Mêmes garanties qu'`executer.rs` : temporaire voisin, refus d'écrire à travers un lien (`verifier_chemin_sans_lien`), lecture seule retirée puis rétablie, date posée, version créée **après** le temporaire complet et avant le renommage, remise en place si le renommage échoue. Le flux source est le lecteur distant.

Les noms distants invalides sous Windows sont refusés par fichier, avec une erreur claire et sans aucune création :
- `CON`, `PRN`, `AUX`, `NUL`, `COM1` à `COM9`, `LPT1` à `LPT9`, avec ou sans extension ;
- les caractères `<>:"|?*` ;
- un point ou une espace finale.

### 5.3 Reprise

- **Dans l'exécution** (toujours si `reprise = true`) : l'emplacement connaît les octets confirmés ; il se reconnecte, repositionne la source (`Source::repositionner`) et poursuit, en FTP par `REST` + `RETR` ou `APPE`, en SFTP par écriture ou lecture à la position. Rapport : `reprises`, `octets_repris`, `reconnexions`.
- **D'une exécution à l'autre** : registre `<dossier_etat>/<nom>.reprise.json`, `{côté, chemin, taille_source, mtime_source, début}`.
  - Une entrée est ajoutée avant le transfert d'un fichier d'au moins `reprise_seuil_mo`, et retirée à la fin du transfert, réussi ou abandonné sans reste. Exécution réelle seulement.
  - Au passage suivant, la reprise n'est **autorisée** que si l'entrée existe, que la source a la même taille et la même date, et que le temporaire est plus court que la source.
  - L'emplacement fait alors un **contrôle de recouvrement** : il compare les `min(1 Mio, taille_tmp)` derniers octets du temporaire à la source à la même position. Une différence fait tout recommencer à zéro (temporaire supprimé).
  - Les entrées de plus de 30 jours sont purgées.
  - `decider_reprise` est une fonction pure, testée sous Linux.
- **Téléchargement** (distant → local) : symétrique. Le temporaire local est repris, la source distante est relue à partir de la position.
- **Simulation et plan** : aucun transfert, aucune écriture du registre.

### 5.4 Versions `$SRV$` côté distant

- Nom de version, dossier (`par_dossier` ou `racine`), exclusions et sélection des versions à purger : fonctions **pures** extraites de `versions.rs` (partie disque inchangée).
- Côté distant, l'exécuteur calcule le chemin relatif de la version et le passe à `ecrire_fichier` (remplacement) ; pour une suppression, il fait `creer_dossier` puis `renommer`.
- Purge : `lister_dossier($SRV$)`, sélection pure, `supprimer`. Un échec donne un avertissement, comme en v0.3.
- Le scan ignore toujours `$SRV$` et `*.syncrust.tmp`, `*.ancien.syncrust.tmp` compris (insensible à la casse).

### 5.5 Vérification après copie (`copie.verifier`)

- La source est hachée (blake3) **au fil** du transfert.
- La destination est relue : téléchargement du **temporaire** distant (avant renommage) ou lecture du temporaire local, puis comparaison.
- Un échec fait recommencer (`copie.essais`, `copie.pause_s`). Échec final : destination d'origine conservée, `verifications_echouees`.
- Coût : un téléchargement par fichier écrit côté distant (point P5).

### 5.6 Comparaison du contenu (`methode_lente`)

`plan.rs` reçoit un `&mut dyn ComparateurContenu`. Pour le disque, c'est `contenus_identiques` (inchangé). Pour un côté distant, c'est un hachage par lecture via `Emplacement::ouvrir_lecture`. Mêmes règles qu'en v0.2 : une erreur donne un avertissement et un fichier considéré identique.

### 5.7 Perte de connexion

Après `essais` reconnexions échouées, l'emplacement renvoie une `ErreurEmplacement { fatale: true }`. L'exécuteur arrête alors l'exécution :
- message d'abandon « connexion perdue avec sftp://hote:22 : exécution interrompue » ;
- code 3, comme `max_erreurs` ;
- nombre d'actions non exécutées au journal ;
- état de base **non** enregistré ;
- table et registre enregistrés, pour ce qui a réussi.

---

## 6. Sécurité

### 6.1 Clé d'hôte SFTP (décision 2)

**Fichier** : `data\hotes_connus` (MCP : `<racine>\data\hotes_connus`). Texte UTF-8, une ligne par hôte : `[hote]:port algorithme clé_publique_base64 # SHA256:empreinte AAAA-MM-JJ`. On garde la **clé complète** : la comparaison est exacte et l'empreinte reste affichable. Écriture atomique (temporaire puis renommage). Lignes illisibles conservées telles quelles, avec un avertissement.

**Algorithme** (`decider_cle_hote`, pur) :

| Situation | Décision |
|---|---|
| `cle_hote` imposée | comparaison stricte de l'empreinte SHA-256 ; égale : accepté, **rien n'est mémorisé** ; différente : refus |
| Hôte connu, même clé | accepté |
| Hôte connu, clé différente (quel que soit l'algorithme) | **refus net** : « LA CLÉ D'HÔTE DE [hote]:port A CHANGÉ (connue : SHA256:…, reçue : SHA256:…) ; si le changement est légitime : `syncrust hote oublier [hote]:port` ». Code 2, aucune authentification envoyée, rien écrit |
| Hôte inconnu, `premier_contact = refuser` | refus (« hôte inconnu ; vérifiez puis mémorisez avec `syncrust hote verifier <url>` ») |
| Hôte inconnu, `premier_contact = memoriser` | voir ci-dessous |

Les algorithmes de clé d'hôte préférés sont ordonnés pour placer **d'abord celui déjà connu** : un serveur qui offre ed25519 et RSA ne donne pas une fausse alerte.

**Premier contact selon le contexte** (proposition, point P3) :

| Contexte | Comportement | Justification |
|---|---|---|
| Exécution réelle (CLI, MCP) | accepté et **mémorisé** ; avertissement du rapport « clé d'hôte de [h]:p mémorisée : SHA256:… » (code 1 au premier passage) | décision TOFU de l'utilisateur ; l'avertissement rend le premier contact visible |
| Simulation, `plan` (CLI `plan`, `syncrust_plan`) | accepté **pour cette exécution seulement**, **non mémorisé** ; même avertissement, avec « non mémorisée (simulation) » | invariant v0.2 : la simulation n'écrit rien hors du journal. Le risque est le même qu'au premier passage réel : s'il y a un intermédiaire, il voit l'authentification dans les deux cas. Refuser empêcherait de simuler avant le premier passage réel |
| `premier_contact = refuser` | refus dans tous les contextes | |
| Clé changée | refus dans tous les contextes | |

**Vérification explicite** : `syncrust hote verifier <url>` (CLI interactive) se connecte **sans s'authentifier**, affiche l'empreinte et demande « Mémoriser ? (o/N) ». `syncrust hote lister` et `syncrust hote oublier <[hote]:port>` complètent.

**Sous MCP** :
- fichier sous `<racine>\data\` ;
- mêmes règles ;
- outils `syncrust_hotes_lister` et `syncrust_hote_oublier` ;
- pas d'outil « mémoriser » : la mémorisation passe par une exécution réelle, ce qui teste le vrai chemin ;
- la clé du serveur de test est persistée (empreinte stable entre deux redémarrages) et `syncrust_serveurs_test_regenerer {"objet":"cle_hote"}` la change pour tester le refus.

### 6.2 Certificats FTPS (décision 3)

- **Sans épinglage** : `rustls-platform-verifier`, c'est-à-dire le magasin Windows, le nom d'hôte de l'URL (SAN DNS ou IP) et la date de validité. Un certificat auto-signé est refusé (« certificat non approuvé par le système ; pour un certificat auto-signé, épinglez son empreinte : SHA256 … »). L'empreinte reçue est citée pour aider l'utilisateur.
- **Avec `empreinte_certificat`** : accepté **si et seulement si** le SHA-256 du certificat final correspond (le nom d'hôte et la chaîne ne sont pas vérifiés) ; un certificat expiré donne un avertissement. Une empreinte différente est refusée, **même si la chaîne est valide**.
- Les signatures de la négociation TLS restent vérifiées dans les deux cas (`verify_tls12_signature` / `verify_tls13_signature`).
- **Aucune option « tout accepter »** : ni dans le profil, ni dans le code (pas de vérificateur complaisant, même en `cfg(test)` ; les tests utilisent l'épinglage).
- **Canal de données** : même `ClientConfig`, donc reprise de session TLS (exigée par certains serveurs, R4). `PROT P` est toujours demandé ; un refus est une erreur, jamais un repli en clair.
- **FTP en clair** (`ftp://`) : permis, avec une ligne d'information au journal (« FTP non chiffré : identifiants et données circulent en clair »). Voir P7.

### 6.3 Secrets

- Le profil ne contient que des **noms** d'entrées du coffre v0.3 (`identifiant`, `phrase_cle`). Une URL avec identifiants est refusée (§3.1).
- Un secret cité et absent est refusé avant le programme « avant » (`verifier_profil`), comme en v0.3.
- **Masquage** : toute chaîne venant d'un client (erreur suppaftp ou russh, réponse du serveur) passe par `masquer(texte, &[mot_de_passe, phrase])`, qui remplace chaque occurrence par `***` avant le journal, le rapport ou une erreur. Tests de recherche automatique dans journal, rapport, sortie MCP et `Debug` des structures.
- La configuration de connexion n'implémente pas `Debug` avec les secrets (`Secret` est déjà masqué). Les phrases de passe sont en `Zeroizing<String>`. Limite connue : une copie interne aux bibliothèques (`login(&str)`, russh) n'est pas effacée.
- Le nom d'utilisateur est journalisé (« Connexion sftp://nas:22 (utilisateur sauvegarde) »), comme pour le réseau v0.3.

### 6.4 Confinement MCP

- **Aucune URL distante n'est permise par défaut.** Sont autorisées :
  1. avec `--serveurs-test` : `ftp://127.0.0.1:<port FTP>`, `ftpes://127.0.0.1:<port FTP>`, `ftps://127.0.0.1:<port implicite>` et `sftp://127.0.0.1:<port SFTP>` (et `localhost`), **avec les ports exacts des serveurs de test**. Jamais un autre port local, sinon un `sshd` local donnerait accès au dossier personnel ;
  2. `--hote-distant <préfixe d'URL>` (répétable, ex. `sftp://nas.local:22/srv/recette`) : contrôle lexical comme `--racine-reseau` (protocole, hôte et port égaux, chemin préfixe par composants, sans `..`).
- Le contrôle est fait dans le cœur (`OptionsLancement::hotes_autorises: Option<Vec<PrefixeDistant>>` ; `None` en CLI) **et** par `syncrust_creer_profil` et `syncrust_ecrire_fichier` (profil).
- `cle_privee` doit être sous la racine MCP. Le coffre MCP reste `<racine>\data\secrets`.
- Un côté local d'un profil MCP situé sous `<racine>\serveurs_test\` est refusé : il recouvrirait la racine d'un serveur de test, ce que le contrôle « dossiers distincts » ne voit pas à travers le réseau.
- Réponses MCP : URL sans identifiant (aucun n'est possible), chemins relatifs à la racine (filet `assainir_valeur` inchangé), empreintes publiques permises.

### 6.5 Chemins et liens distants

- Les noms reçus d'un serveur contenant `/`, `\`, NUL ou un caractère de contrôle, ou égaux à `.` ou `..`, sont **ignorés** avec un avertissement. Le dossier parent est marqué `contient_ecartes` (jamais supprimé comme orphelin).
- **Collision de casse** (`A.txt` et `a.txt` dans le même dossier distant) : les deux sont ignorés avec un avertissement, parent marqué `contient_ecartes`. Sans cette règle, la carte insensible à la casse en perdrait un, et le miroir pourrait supprimer l'autre.
- **Liens symboliques SFTP** (`lstat`) et LIST `l…` : toujours **ignorés**, jamais suivis, chemin inscrit dans `ResultatScan::liens_ignores`. L'exécuteur refuse toute écriture ou suppression dont un composant parent est un lien ignoré (« chemin traversant un lien »). En MLSD, `type=OS.unix=slink` est traité de même ; un serveur qui résout les liens sans le dire ne peut pas être détecté (documenté).
- La racine distante elle-même peut être un lien (comme en v0.3).
- Le serveur de test n'implémente ni `SYMLINK` ni `READLINK` et refuse de suivre un lien qui sortirait de sa racine.

---

## 7. Serveurs de test intégrés (décision 1)

### 7.1 Crate `syncrust-serveurs-test`

```rust
pub struct OptionsServeurs { pub racine: PathBuf, pub ports: PortsPreferes /* 52121, 52990, 52222 ; 0 = éphémère */ }
pub struct Serveurs { /* threads, runtime, état partagé */ }
impl Serveurs {
    pub fn demarrer(o: OptionsServeurs) -> std::io::Result<Serveurs>;  // écoute 127.0.0.1 UNIQUEMENT
    pub fn infos(&self) -> InfosServeurs;
    pub fn configurer(&self, p: Protocoles, pannes: Pannes);              // remise à zéro : Pannes::default()
    pub fn regenerer(&mut self, objet: Regeneration /* CleHote | Certificat */) -> std::io::Result<()>;
    pub fn arreter(self);                                                // aussi par Drop
}
pub struct InfosServeurs { pub ftp: u16, pub ftps_implicite: u16, pub sftp: u16,
    pub empreinte_cle_hote: String /* SHA256:… */, pub empreinte_certificat: String /* hex SHA-256 */,
    pub comptes: Vec<CompteTest>, pub racine_ftp: PathBuf, pub racine_sftp: PathBuf }
pub struct CompteTest { pub protocole: &'static str, pub utilisateur: String,
    pub mot_de_passe: zeroize::Zeroizing<String>, pub cle_privee: Option<PathBuf>, pub phrase: Option<zeroize::Zeroizing<String>> }
#[derive(Default)] pub struct Pannes { pub couper_apres_octets: Option<u64>, pub une_fois: bool,
    pub refuser_connexions: bool, pub refuser_connexions_apres_coupure: bool, pub sans_mfmt: bool, pub sans_mlsd: bool, pub sans_setstat: bool,
    pub sans_posix_rename: bool, pub refuser_renommage_ecrasant: bool, pub exiger_tls: bool,
    pub decalage_dates_s: i64, pub corrompre_une_ecriture: bool, pub latence_ms: u32 }
```

- **Persistance sous `<racine>`** :
  - `serveurs_test/etat/cle_hote_ed25519`, `certificat.pem` ;
  - comptes : mots de passe aléatoires de 24 caractères ;
  - clés client `serveurs_test/cles/client_ed25519` (chiffrée), `client_rsa` (chiffrée), `client_ecdsa` (non chiffrée), clés publiques autorisées.

  Les empreintes et les comptes restent stables entre deux démarrages.
- **Racines servies** : `serveurs_test/ftp/` (FTP et FTPS implicite) et `serveurs_test/sftp/`. Contenu inspectable avec l'outil existant `syncrust_lister`.
- **Confinement serveur** :
  - chemins normalisés lexicalement ;
  - `..` refusé ;
  - chemin canonique vérifié sous la racine avant chaque ouverture ;
  - aucun lien créé ;
  - adresse d'écoute codée en dur à `127.0.0.1` (pas d'option) ;
  - `PORT`/`EPRT` vers une autre adresse que 127.0.0.1 refusé.
- **Serveur FTP maison** : threads std, rustls serveur (ring), environ 1 200 lignes.
  - Commandes : USER, PASS, AUTH TLS, PBSZ, PROT, FEAT, OPTS UTF8, SYST, TYPE, PWD, CWD, CDUP, MKD, RMD, DELE, RNFR, RNTO, SIZE, MDTM, MFMT, MLSD, MLST, LIST (format Unix, dates à la minute ou à l'année : exerce `date_approx`), NLST, PASV, EPSV, PORT, EPRT, REST, RETR, STOR, APPE, NOOP, QUIT, ABOR.
  - Second port en TLS implicite.
  - Pannes appliquées aux transferts et aux réponses (FEAT sans MFMT ni MLST, RNTO vers un nom existant refusé en 550…).
- **Serveur SFTP** : russh serveur + `russh_sftp::server::Handler` sur le disque confiné.
  - Authentification par mot de passe et par clé publique (liste autorisée).
  - Extension `posix-rename@openssh.com` (désactivable).
  - `SSH_FXP_RENAME` refusé si la cible existe (comportement OpenSSH v3).
  - Runtime tokio multi-thread dans un thread dédié.
- **Jamais dans `syncrust.exe`** : contrôle CI `cargo tree -p syncrust-cli -e normal` sans `syncrust-serveurs-test`, `rcgen`, `tokio` ni `russh` serveur (tokio et russh restent légitimes via `syncrust-distant` : on cible le nom du crate de test et `rcgen`).

### 7.2 Dans `syncrust-mcp`

- Option `--serveurs-test` (coupée par défaut). Sans elle, les outils ci-dessous répondent « serveurs de test désactivés (option --serveurs-test) ».
- **Outils** :

  | Outil | Effet |
  |---|---|
  | `syncrust_serveurs_test_demarrer {}` | démarre (idempotent) et renvoie les ports, `empreinte_cle_hote`, `empreinte_certificat`, `comptes: [{protocole, utilisateur, secret, cle_privee?, secret_phrase?}]` et les racines (relatives). Les comptes sont **inscrits dans le coffre MCP** (`test-ftp`, `test-sftp`, `test-sftp-phrase`) ; **aucun mot de passe n'est renvoyé** |
  | `syncrust_serveurs_test_etat {}` | même réponse, plus `actifs: bool` et les pannes en cours |
  | `syncrust_serveurs_test_arreter {}` | arrête les serveurs (arrêt aussi à la fin du processus) |
  | `syncrust_serveurs_test_configurer {protocole: "ftp"\|"sftp"\|"tous", …champs de Pannes}` | applique des pannes ; `{}` remet à zéro |
  | `syncrust_serveurs_test_regenerer {objet: "cle_hote"\|"certificat"}` | nouvelle clé ou nouveau certificat, nouvelles empreintes |

- Les ports des serveurs démarrés alimentent `hotes_autorises` (§6.4).

### 7.3 Dans la CI

Les tests d'intégration de `syncrust-distant` et de `syncrust-mcp` démarrent les serveurs **dans le processus de test** (racine `tempfile`, ports éphémères) sur `windows-latest` et sous Linux. Il n'y a ni installation, ni service, ni étape PowerShell. L'écoute sur 127.0.0.1 ne déclenche pas d'invite du pare-feu sur le runner.

---

## 8. Interfaces à figer (lot 0)

```rust
// ---------- core/src/distant/mod.rs ----------
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Protocole { Ftp, FtpsExplicite, FtpsImplicite, Sftp }
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CibleDistante { pub protocole: Protocole, pub hote: String, pub port: u16,
    /// Chemin décodé, séparateur `/`, commençant par `/` (absolu) ou `~/` (dossier de connexion).
    pub chemin: String }
impl CibleDistante {
    pub fn description(&self) -> String;            // "sftp://hote:22/chemin" (jamais d'identifiant)
    pub fn cle_hote(&self) -> String;               // "[hote]:port"
    pub fn recouvre(&self, autre: &CibleDistante) -> bool;  // même hôte, port et chemin, ou imbriqués
}
/// `Ok(None)` : pas une URL (chemin local) ; `Err` : protocole inconnu ou URL invalide.
pub fn analyser_url(texte: &str) -> Result<Option<CibleDistante>>;
pub enum Racine { Locale(PathBuf), Distante(CibleDistante) }
#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum CoteProfil { Gauche, Droite }
#[derive(Debug, Clone, PartialEq, Eq)] pub struct PrefixeDistant { pub cible: CibleDistante }
pub struct ContexteDistant<'a> { pub simulation: bool, pub plan_seul: bool,
    pub coffre: Option<&'a Coffre>, pub dossier_donnees: Option<&'a Path>, pub confinement: Option<&'a Path> }
pub trait FabriqueDistant: Send + Sync {
    /// Connecte et authentifie (TLS, clé d'hôte, TOFU selon le contexte). Les avertissements
    /// (clé mémorisée, FTP en clair…) vont au journal ; ceux du rapport sont renvoyés.
    fn ouvrir(&self, cible: &CibleDistante, options: &OptionsDistant, ctx: &ContexteDistant,
              journal: &mut Journal) -> Result<(Box<dyn Emplacement>, Vec<String>)>;
}

// ---------- core/src/profil.rs ----------
pub struct OptionsDistant { pub identifiant: String, pub cle_privee: Option<PathBuf>, pub phrase_cle: String,
    pub cle_hote: String, pub premier_contact: PremierContact, pub empreinte_certificat: String,
    pub mode_ftp: ModeFtp, pub liste: ModeListe, pub mdtm_par_fichier: bool, pub encodage: Encodage,
    pub pose_date: PoseDate, pub decalage_dates_s: i64, pub delai_connexion_s: u32, pub delai_operation_s: u32,
    pub essais: u32, pub pause_s: u32, pub reprise: bool, pub reprise_seuil_mo: u32 }
pub enum PremierContact { Memoriser, Refuser }   pub enum ModeFtp { Passif, Actif }
pub enum ModeListe { Auto, Mlsd, List }          pub enum Encodage { Auto, Utf8, Latin1 }
pub enum PoseDate { Auto, Mfmt, SiteUtime, Aucune }
pub struct Distant { pub gauche: Option<OptionsDistant>, pub droite: Option<OptionsDistant> }
// Profil += #[serde(default, skip_serializing_if = "est_defaut")] pub distant: Distant,
impl Profil { pub fn racine(&self, c: CoteProfil) -> Result<Racine>; pub fn est_distant(&self) -> bool;
              pub fn options_distant(&self, c: CoteProfil) -> OptionsDistant /* défaut si absent */; }

// ---------- core/src/emplacement.rs (ajouts) ----------
pub trait Source: std::io::Read { fn repositionner(&mut self, position: u64) -> std::io::Result<()>; }
impl Source for std::fs::File { /* seek */ }
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OptionsEcriture { /// Chemin relatif où déplacer l'ancien contenu (version), le cas échéant.
    pub version: Option<String>, /// Reprise d'une exécution précédente autorisée (registre).
    pub reprise_autorisee: bool }
// Ecriture += pub repris_depuis: u64, pub reconnexions: u32, pub date_posee: bool
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Capacites { pub lecture: bool, pub dates_exactes: bool, pub renommage_ecrasant: bool,
    pub reprise: bool, pub versions_internes: bool /* ZIP */ }
#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum NatureElement { Fichier, Dossier, Lien, Autre }
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementDistant { pub nom: String, pub nature: NatureElement, pub taille: u64,
    pub mtime: Option<i64>, pub date_approx: bool }
#[derive(Debug, Clone, PartialEq, Eq)] pub struct ErreurEmplacement { pub fatale: bool, pub message: String }
// impl Display ; impl From<ErreurEmplacement> for String
pub trait Emplacement {
    /* v0.3 inchangé, sauf : */
    fn ecrire_fichier(&mut self, chemin: &str, source: &mut dyn Source, meta: &MetaSource,
                      options: &OptionsEcriture) -> std::result::Result<Ecriture, String>;
    /* v0.4, avec défaut « non pris en charge » : */
    fn capacites(&self) -> Capacites { Capacites { versions_internes: true, ..Default::default() } }
    fn lister_dossier(&mut self, chemin: &str) -> Result<Vec<ElementDistant>, ErreurEmplacement>;
    fn ouvrir_lecture(&mut self, chemin: &str, position: u64) -> Result<Box<dyn Source + '_>, ErreurEmplacement>;
    fn renommer(&mut self, de: &str, vers: &str) -> Result<(), ErreurEmplacement>;  // n'écrase JAMAIS
    fn poser_date(&mut self, chemin: &str, mtime: SystemTime) -> Result<bool, ErreurEmplacement>;
    fn taille(&mut self, chemin: &str) -> Result<Option<u64>, ErreurEmplacement>;
    /// Restaure `X.ancien.syncrust.tmp` vers `X` (§5.1) ; exécution réelle seulement.
    fn restaurer_mises_de_cote(&mut self, chemins: &[String], j: &mut Journal) -> Vec<String>;
}
// L'emplacement distant implémente `lister(filtre)` par `distant::scan::parcourir_arborescence`.

// ---------- core/src/scan.rs ----------
// Entree += pub date_approx: bool            (défaut false : date fiable)
// ResultatScan += pub liens_ignores: Vec<String>, pub mises_de_cote: Vec<String>

// ---------- core/src/plan.rs ----------
pub trait ComparateurContenu { fn identiques(&mut self, g: &str, d: &str) -> std::io::Result<bool>; }
pub fn planifier_avec(p: &Profil, g: &CarteEntrees, d: &CarteEntrees, base: Option<&Etat>, maintenant: i64,
                      comparateur: &mut dyn ComparateurContenu) -> Plan;   // planifier/planifier_a : inchangés (disque)

// ---------- core/src/etat.rs ----------
pub fn enregistrer_depuis_cartes(p: &Profil, plan: &Plan, g: &CarteEntrees, d: &CarteEntrees) -> Result<()>;
// enregistrer_apres_execution (disque) : inchangé, réécrit au-dessus de enregistrer_depuis_cartes

// ---------- core/src/distant/executer.rs ----------
pub fn executer_entre_emplacements(p: &Profil, plan: &Plan, simulation: bool, j: &mut Journal,
    gauche: &mut dyn Emplacement, droite: &mut dyn Emplacement, suivi: &mut SuiviDistant) -> Rapport;
pub struct SuiviDistant { pub dates: TableDates, pub reprise: RegistreReprise }   // chargés et enregistrés par le moteur

// ---------- core/src/executer.rs ----------
// Rapport += reprises, octets_repris, reconnexions, dates_non_posees, cles_hote_memorisees (usize/u64, Serialize)
// erreur.rs += Erreur::Distant(String)   (connexion, authentification, clé d'hôte, certificat)

// ---------- core/src/session.rs ----------
// OptionsLancement += pub distant: Option<Arc<dyn FabriqueDistant>>,
//                     pub dossier_donnees: Option<PathBuf>,          // hotes_connus ; None : secrets::dossier_donnees()
//                     pub hotes_autorises: Option<Vec<PrefixeDistant>>  // None : tous (CLI) ; Some : MCP
// (OptionsLancement perd `Debug` dérivé : Debug manuel, la fabrique affichée « <fabrique> »)
// Session += pub distants: Vec<Box<dyn Emplacement>>  (fermés à la destruction, après le programme « après »)

// ---------- core/src/distant/hotes_connus.rs ----------
pub struct HotesConnus { /* lignes */ }
impl HotesConnus { pub fn charger(dossier: &Path) -> Result<HotesConnus>; pub fn chercher(&self, cle_hote: &str) -> Option<&HoteConnu>;
    pub fn ajouter(&mut self, h: HoteConnu); pub fn oublier(&mut self, cle_hote: &str) -> bool; pub fn enregistrer(&self, dossier: &Path) -> Result<()>; }
pub enum DecisionCle { Accepter, AccepterEtMemoriser, AccepterSansMemoriser, Refuser(String) }
pub fn decider_cle_hote(recue: &HoteConnu, connue: Option<&HoteConnu>, imposee: Option<&str>,
                        premier_contact: PremierContact, simulation_ou_plan: bool) -> DecisionCle;
```

---

## 9. Lots

Fichiers « possédés » par lot, pour limiter les conflits. Tous les lots respectent AGENTS.md : français, `Erreur`, pas d'`unwrap` hors tests, simulation étanche, option pilotable par MCP, `fmt`/`clippy -D warnings`/`test`/`build --release` verts.

### Lot 0 : socle (série, fusionné avant les autres)

Développeur Rust, effort `high`. Environ 1 200 lignes avec tests.

- **Contenu** :
  - **Dépendances** : `Cargo.toml` du workspace (MSRV selon P1), crates `syncrust-distant` et `syncrust-serveurs-test` créés (squelettes : modules documentés, fonctions `todo!()` interdites ; corps qui renvoient `Erreur::Distant("non implémenté (lot X)")`), `Cargo.lock` en une fois, version 0.4.0.
  - **Tout le §8** :
    - types et sérialisation de `[distant.*]` ;
    - `analyser_url` **complet** ;
    - `verifier_coherence` (§3.4) ;
    - trait étendu ; adaptation de `compression/*` (signature `ecrire_fichier`, `versions_internes`) ;
    - `EmplacementMemoire` **complet** ;
    - `hotes_connus.rs` **complet** ;
    - `Entree::date_approx`, `ResultatScan` ;
    - `Rapport`, `Erreur::Distant`, `OptionsLancement`, `Session`.
  - **Moteur** :
    - branche `est_distant()` dans `lancer_avec_options` et `calculer_plan` (§1.4), qui appelle les fonctions des lots A et B (corps provisoires) ;
    - garde des usages locaux de `profil.gauche`/`droite` (`moteur.rs`, `session.rs`, `vss.rs`, `securite.rs`, `variables.rs` pour `THISPATH`, `emplacement.rs` ; 50 occurrences recensées) : aucun `is_dir`, `create_dir_all` ni `canonicalize` sur une URL ;
    - refus clair si une URL est donnée et `o.distant` est `None`.
  - **CLI** : injection de `syncrust_distant::Fabrique`, sous-commande `hote` (bouchon), affichage des nouveaux compteurs.
  - **MCP** :
    - `Config += serveurs_test: bool, hotes_distants: Vec<PrefixeDistant>` ;
    - analyse de `--serveurs-test` et `--hote-distant` ;
    - confinement des URL (§6.4) dans `outils.rs` ;
    - fichiers `outils_serveurs_test.rs` et `outils_distant.rs` (`liste()`/`appeler()` vides) ;
    - injection de la fabrique.
  - **Tests** : fichiers vides `v04_*` ; étapes CI (§11.3).
- **Critères d'acceptation** :
  - [ ] Suite v0.3 verte sans modification autre que mécanique (`Entree { .., ..Default::default() }`, appels `ecrire_fichier` du ZIP).
  - [ ] Profil v0.3 relu et réécrit à l'identique (aller-retour TOML).
  - [ ] Table de tests `analyser_url` : protocoles, ports par défaut, IPv6, `%20`, `/~/`, refus (`user@`, `user:mdp@` sans fuite du mot de passe dans l'erreur, `..`, `?`, `http://`, port 0 ou 70000, hôte vide).
  - [ ] Table de tests `verifier_coherence` (§3.4).
  - [ ] `decider_cle_hote` : chaque ligne des tableaux du §6.1.
  - [ ] `hotes_connus` : aller-retour, ligne illisible conservée, écriture atomique.
  - [ ] Profil distant sans fabrique : erreur claire, journal « Fin (échec) », aucun dossier créé (ni `sftp:`, ni autre).
  - [ ] MCP : URL vers un hôte non autorisé, vers 127.0.0.1:22, avec identifiants, ou de protocole inconnu : refus par `syncrust_creer_profil` et par `syncrust_executer` (`stdio_v04_confinement.rs`).
  - [ ] `cargo tree -p syncrust-cli` ne contient ni `syncrust-serveurs-test` ni `rcgen`.

### Lot A : scan distant, dates, plan, état (cœur)

Développeur, effort `high`.

- **Fichiers possédés** : `core/src/distant/scan.rs`, `core/src/distant/dates.rs`, `core/src/plan.rs`, `core/src/comparaison.rs`, `core/src/etat.rs`, `core/tests/v04_scan_distant.rs`, `core/tests/v04_dates.rs`, `core/tests/v04_plan_distant.rs`.
- **Contenu** :
  - `parcourir_arborescence(lister_dossier, racine, OptionsScan)`, qui reprend les helpers purs de filtre de `scan.rs` (extraits en `pub(crate)` sans changement de comportement ; seule modification permise dans `scan.rs`) ;
  - noms réservés, tailles, inclusions et exclusions, `contient_ecartes`, collisions de casse, noms invalides, liens ignorés, mises de côté (§5.1) ;
  - table des dates : chargement, substitution, mise à jour, nettoyage ;
  - règles `date_approx` (§4.4) dans `plan.rs` ;
  - `ComparateurContenu` et `planifier_avec` ;
  - `enregistrer_depuis_cartes`.
- **Critères d'acceptation** :
  - [ ] Avec `EmplacementMemoire` : un filtre donne les mêmes entrées qu'un scan disque de la même arborescence (test de parité sur 10 arborescences, Unicode et casse compris).
  - [ ] Collision `A.txt`/`a.txt` : les deux ignorés ; avertissement ; miroir sans aucune suppression ; parent conservé.
  - [ ] Lien distant ignoré et inscrit ; nom invalide (`a\b`, `..`) ignoré.
  - [ ] Table : écriture seulement si la date observée ≠ référence, substitution, fichier modifié sur le serveur vu comme modifié, nettoyage, aucune écriture en simulation.
  - [ ] `date_approx` : tableau du §4.4, synchro sans aucun écrasement (conflit).
  - [ ] `planifier` (disque) inchangé : suite v0.2/v0.3 verte.
  - [ ] État : `enregistrer_depuis_cartes` donne le même fichier qu'`enregistrer_apres_execution` sur disque.

### Lot B : exécuteur générique, `EmplacementLocal`, versions distantes, reprise (cœur, sensible)

Développeur, effort `high`. AGENTS.md conseille **Fable 5.2 `high`** (évolution lourde du moteur : risque de perte de données).

- **Fichiers possédés** : `core/src/distant/executer.rs`, `core/src/distant/local.rs`, `core/src/distant/reprise.rs`, `core/src/versions.rs` (extraction de la partie pure, partie disque inchangée), `core/tests/v04_executer.rs`, `core/tests/v04_parite.rs`, `core/tests/v04_reprise.rs`.
- **Contenu** :
  - toutes les actions du plan dans les deux sens (`CopierLien*`/`CopierSecurite*` : erreur « non pris en charge », que la cohérence rend impossible) ;
  - versions distantes et purge ;
  - vérification (§5.5) ;
  - `max_erreurs` ; erreur fatale (§5.7) ;
  - restauration des mises de côté ;
  - `EmplacementLocal` (§5.2, lecture par `LecteurSource` : verrous et VSS) ;
  - registre et `decider_reprise` ;
  - `restaurer_mises_de_cote` côté local.
- **Critères d'acceptation** :
  - [ ] **Parité** : 25 scénarios v0.2/v0.3 (sauvegarde, miroir, synchro, conflits, propagation des suppressions, versions `par_dossier`/`racine`, `ne_pas_remplacer_par_vide`, lecture seule, `max_erreurs`) exécutés par `executer_session` (disque/disque) puis par `executer_entre_emplacements(EmplacementLocal, EmplacementLocal)`. Mêmes arborescences finales, mêmes compteurs.
  - [ ] Avec `EmplacementMemoire` en destination :
    - coupure après N octets suivie d'une reprise : contenu identique, `reprises = 1`, aucun `.syncrust.tmp` restant ;
    - coupure définitive : final **intact** (ancien contenu) et erreur ;
    - renommage écrasant refusé : remplacement par mise de côté réussi ;
    - panne entre la mise de côté et le renommage : restauration au passage suivant, **aucune suppression propagée en synchro** ;
    - version créée seulement après un temporaire complet ;
    - erreur fatale : abandon, code 3, état non enregistré ;
    - simulation : aucun appel d'écriture (l'emplacement en mémoire compte les appels).
  - [ ] Reprise inter-exécutions : source inchangée et recouvrement correct donnent une reprise ; source modifiée ou recouvrement faux redémarrent à zéro ; registre jamais écrit en simulation.
  - [ ] Garde-fous appliqués avant tout appel d'écriture (miroir, source vidée : abandon, zéro appel).

### Lot E : serveurs de test et outils MCP des serveurs

Développeur, effort `medium`. Peut démarrer avec A et B.

- **Fichiers possédés** : `crates/syncrust-serveurs-test/**`, `mcp/src/outils_serveurs_test.rs`, `mcp/tests/stdio_v04_serveurs.rs`.
- **Contenu** : §7.1 et §7.2.
- **Critères d'acceptation** :
  - [ ] Écoute sur 127.0.0.1 seulement (test : connexion refusée sur l'adresse de la carte réseau, si elle existe).
  - [ ] `..` et chemin absolu refusés.
  - [ ] Clé et certificat persistés (mêmes empreintes après redémarrage) ; `regenerer` les change.
  - [ ] Chaque panne observable par un client de test minimal (pyftpdlib non requis : tests avec les clients des lots C et D quand ils sont fusionnés ; avant cela, tests bruts par socket pour FTP et par russh pour SFTP).
  - [ ] MCP : `demarrer`/`etat`/`arreter`/`configurer`/`regenerer`. Comptes inscrits au coffre (vérifiés par `syncrust_secret_lister`). Aucun mot de passe dans les réponses (test de recherche). Outils refusés sans `--serveurs-test`.

### Lot C : client FTP / FTPS (après A et E)

Développeur, effort `medium`/`high`.

- **Fichiers possédés** : `distant/src/ftp/**`, `distant/src/tls.rs`, `distant/src/masque.rs`, `distant/tests/v04_ftp.rs`.
- **Contenu** :
  - connexion clair / explicite / implicite, passif / actif ;
  - `FEAT` → capacités ; `OPTS UTF8 ON` ; Latin-1 ;
  - MLSD/LIST (+ `MDTM`), `decalage_dates_s` ;
  - `MFMT`/`SITE UTIME` + contrôle par relecture ;
  - écriture atomique (§5.1) ; reprise `REST`/`APPE` ;
  - reconnexion, `NOOP` avant une opération après une longue inactivité ;
  - vérificateur TLS (§6.2) ; masquage.
- **Critères d'acceptation** (contre `syncrust-serveurs-test`, sous Linux et en CI Windows) :
  - [ ] Sauvegarde, miroir, synchro et gauche distante en `ftp`, `ftpes` et `ftps` ; passif et actif.
  - [ ] Certificat auto-signé refusé sans épinglage, accepté épinglé, refusé avec une empreinte fausse.
  - [ ] Validation « normale » positive : test unitaire avec une AC de test (constructeur `pub(crate)` du vérificateur qui reçoit des racines ; aucune API publique pour ajouter des racines).
  - [ ] Sans MFMT : table des dates ; deuxième passage vide. Sans MLSD : LIST + MDTM, deuxième passage vide. Heure locale (`decalage_dates_s`) détectée par la relecture.
  - [ ] Coupure : reprise dans l'exécution et d'une exécution à l'autre, en envoi et en téléchargement.
  - [ ] Renommage écrasant refusé : mise de côté.
  - [ ] Mauvais mot de passe : `Erreur::Distant`, code 2, mot de passe absent du journal, du rapport et de l'erreur.
  - [ ] Noms Unicode et espaces.

### Lot D : client SFTP et hôtes connus (après A et E)

Développeur, effort `high`.

- **Fichiers possédés** : `distant/src/sftp/**`, `distant/src/fabrique.rs`, `distant/tests/v04_sftp.rs`.
- **Contenu** :
  - runtime `current_thread` par connexion ; `block_on` ; aucun appel depuis un contexte tokio (vérifié : panique claire sinon) ;
  - `check_server_key` → `decider_cle_hote` ; ordre des algorithmes ;
  - mot de passe, clé (+ phrase), succès partiel → mot de passe ;
  - lecture et écriture en **pipeline** (16 requêtes de 32 Kio en vol) ;
  - `fsetstat` ; `posix-rename` ou mise de côté ; `lstat` (liens ignorés) ; reprise par position ;
  - keepalive ; reconnexion ;
  - `Fabrique` (FTP + SFTP).
- **Critères d'acceptation** :
  - [ ] Les quatre modes de bout en bout (dont synchro avec propagation des suppressions et conflit).
  - [ ] TOFU : mémorisé en réel, non mémorisé en simulation et en plan, clé changée refusée sans authentification envoyée (le serveur de test compte les tentatives), `premier_contact = refuser`, empreinte imposée juste ou fausse.
  - [ ] Clés ed25519 chiffrée, RSA chiffrée, ECDSA ; mauvaise phrase : erreur claire sans fuite.
  - [ ] Dates exactes ; `sans_setstat` : table.
  - [ ] Lien côté serveur ignoré ; écriture à travers refusée.
  - [ ] Débit : 64 Mio en boucle locale en moins de 10 s en CI (seuil indicatif, non bloquant au départ).

### Lot F : intégration CLI/MCP, documentation, recette

Développeur, effort `medium` ; puis Testeur.

- **Fichiers possédés** : `cli/src/hote.rs`, `cli/src/main.rs` (affichage), `mcp/src/outils_distant.rs`, `mcp/src/outils.rs` (options `distant` de `syncrust_creer_profil`, validation), `mcp/tests/stdio_v04_distant.rs`, `docs/recette/tests_v0.4.0.json` et `RECETTE_v0.4.0.html`, `docs/ARCHITECTURE.md` (sections v0.4), README, CHANGELOG (par le Documentaliste).
- **Contenu** :
  - `syncrust hote lister|oublier|verifier` ;
  - outils `syncrust_hotes_lister` et `syncrust_hote_oublier` ;
  - paramètre `repeter` de `syncrust_ecrire_fichier` (gros fichiers de recette, borné à 64 Mio) ;
  - bout en bout MCP avec `--serveurs-test` ;
  - recette du §11.4 ;
  - invariants v0.4 dans ARCHITECTURE.md (§11.5).
- **Critères d'acceptation** :
  - [ ] `stdio_v04_distant.rs` déroule par MCP R-03, R-15, R-21, R-23 et R-29 (version automatisée).
  - [ ] `syncrust hote verifier` ne s'authentifie pas.
  - [ ] La recette est générée par `generer_recette.py`.

---

## 10. Ordre et dépendances

1. **Lot 0** (série), fusionné sur `v0.4`, CI verte. Ouvrir tôt une PR brouillon `v0.4` → `main` pour que la CI Windows tourne à chaque poussée (pas de compilation Windows locale).
2. **Vague 1, en parallèle** : A, B et E. Fichiers disjoints. Seuls points communs : la partie pure de `scan.rs` (extraite par A uniquement) et `versions.rs` (B uniquement).
3. **Vague 2, en parallèle** : C et D, sur la base A + E fusionnés. B n'est pas requis pour leurs tests unitaires ; leurs tests de bout en bout passent par le moteur, donc après B.
4. **Vague 3** : F, puis Réflecteur sur l'ensemble, PR, artefact, recette MCP.
5. **Ordre de fusion conseillé** : E, A, B, C, D, F. B est le plus sensible : il est relu sur une base où le scan distant est stable.

---

## 11. Plan de tests

### 11.1 Tests unitaires (Linux et Windows)

- **Purs** :
  - `analyser_url` ;
  - `verifier_coherence` ;
  - `decider_cle_hote` ; format `hotes_connus` ;
  - `decider_reprise` ;
  - table des dates (substitution, nettoyage) ;
  - règles `date_approx` ;
  - noms de version et purge (partie pure) ;
  - noms invalides Windows ; collisions de casse ;
  - analyse des lignes MLSD, LIST Unix et DOS, et des dates MDTM (avec millisecondes, décalage) ;
  - empreinte d'un certificat ; analyse de `empreinte_certificat` et de `cle_hote` ;
  - `masquer`.
- **Avec `EmplacementMemoire`** : tout le lot B (parité, pannes, simulation, garde-fous) et le scan du lot A.

### 11.2 Intégration avec les serveurs de test (CI Windows et Linux)

- `distant/tests/v04_ftp.rs` et `v04_sftp.rs` : serveurs démarrés dans le test (racine `tempfile`, ports éphémères), clients réels, moteur complet (`lancer_avec_options` avec la vraie fabrique).
- `mcp/tests/stdio_v04_*.rs` : serveur MCP lancé avec `--racine <tmp> --serveurs-test`.
- Cas de perte de données obligatoires (AGENTS.md §4), transposés au distant :
  - source vide (garde-fou) ;
  - conflit des deux côtés ;
  - propagation des suppressions ;
  - simulation sans effet (local, distant et `data\`) ;
  - interruption en cours de copie (final intact, puis reprise).

### 11.3 CI (`ci.yml`)

- `cargo test --workspace` couvre l'intégration (aucune étape spéciale ni `continue-on-error`).
- Tâche MSRV : `1.89` (si P1 est accepté).
- **Nouvelle étape** : contrôle que `syncrust-cli` ne dépend pas des serveurs de test :
  ```pwsh
  $t = cargo tree -p syncrust-cli -e normal --prefix none
  if ($t -match 'syncrust-serveurs-test|rcgen') { exit 1 }
  ```
- **Nouvelle étape** : taille des exécutables affichée (`Get-Item target/release/*.exe | Select Name,Length`).
- **Recommandée** : `cargo deny check advisories licenses` (fichier `deny.toml`), car la pile réseau rend les avis de sécurité critiques (cf. russh, §0).

### 11.4 Recette MCP (`docs/recette/tests_v0.4.0.json`)

**Prérequis** : `syncrust-mcp.exe` de l'artefact, configuré avec `--serveurs-test` en plus de `--racine`. Rien d'autre à installer. Tout se déroule par les outils MCP ; les contenus côté serveur se vérifient avec `syncrust_lister` sur `serveurs_test/ftp/…` ou `serveurs_test/sftp/…`. Ports par défaut : FTP 52121, FTPS implicite 52990, SFTP 52222 (si R-00 en donne d'autres, les substituer). Dossier de travail : `r04/`.

```json
{
 "intro": "Recette de la v0.4.0 (emplacements distants FTP, FTPS, SFTP), entièrement déroulable par MCP. Prérequis : syncrust-mcp.exe de l'artefact lancé avec --racine <dossier de test> --serveurs-test. Les serveurs de test écoutent sur 127.0.0.1 ; leur contenu se lit avec syncrust_lister sous serveurs_test/. Ports par défaut : FTP 52121, FTPS implicite 52990, SFTP 52222 (remplacer si R-00 en donne d'autres). Dates fixées (mtime 1700000000 = 14/11/2023 22:13:20 UTC).",
 "tests": [
  {"id":"R-00","s":"Préparation","t":"Version et démarrage des serveurs de test",
   "steps":"MCP syncrust_version {}\nMCP syncrust_serveurs_test_demarrer {}\nMCP syncrust_secret_lister {}",
   "att":"Version 0.4.0. demarrer renvoie les ports ftp, ftps_implicite et sftp, empreinte_cle_hote (SHA256:…), empreinte_certificat (64 chiffres hexadécimaux), les comptes avec les noms de secrets test-ftp, test-sftp, test-sftp-phrase et les clés serveurs_test/cles/client_*. Aucun mot de passe dans la réponse. secret_lister contient les trois secrets (noms seulement)."},
  {"id":"R-01","s":"Serveurs de test","t":"Arrêt, redémarrage : empreintes stables ; outils refusés une fois arrêtés",
   "steps":"MCP syncrust_serveurs_test_etat {}\nMCP syncrust_serveurs_test_arreter {}\nMCP syncrust_serveurs_test_etat {}\nMCP syncrust_serveurs_test_demarrer {}",
   "att":"Après l'arrêt : actifs = false. Après le redémarrage : mêmes ports, même empreinte_cle_hote et même empreinte_certificat qu'en R-00."},
  {"id":"R-02","s":"Confinement","t":"Hôtes, ports et URL refusés",
   "steps":"MCP syncrust_creer_profil {\"profil\":\"r04/x1.toml\",\"gauche\":\"r04/x/g\",\"droite\":\"sftp://example.org/srv\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-sftp\"}}}}\nMCP syncrust_creer_profil {\"profil\":\"r04/x2.toml\",\"gauche\":\"r04/x/g\",\"droite\":\"sftp://127.0.0.1:22/\",\"mode\":\"sauvegarde\"}\nMCP syncrust_creer_profil {\"profil\":\"r04/x3.toml\",\"gauche\":\"r04/x/g\",\"droite\":\"ftp://u:Secret123@127.0.0.1:52121/x\",\"mode\":\"sauvegarde\"}\nMCP syncrust_creer_profil {\"profil\":\"r04/x4.toml\",\"gauche\":\"r04/x/g\",\"droite\":\"http://127.0.0.1/x\",\"mode\":\"sauvegarde\"}\nMCP syncrust_creer_profil {\"profil\":\"r04/x5.toml\",\"gauche\":\"r04/x/g\",\"droite\":\"ftp://127.0.0.1:52121/a/../../b\",\"mode\":\"sauvegarde\"}\nMCP syncrust_creer_profil {\"profil\":\"r04/x6.toml\",\"gauche\":\"serveurs_test/ftp/g\",\"droite\":\"ftp://127.0.0.1:52121/x\",\"mode\":\"sauvegarde\"}",
   "att":"Six refus clairs : hôte non autorisé ; port local qui n'est pas un serveur de test ; identifiants interdits dans l'URL (le texte Secret123 n'apparaît PAS dans le message) ; protocole non pris en charge ; « .. » refusé ; côté local sous serveurs_test refusé. Aucun fichier de profil créé."},
  {"id":"R-03","s":"FTP","t":"FTP en clair, passif : sauvegarde, dates exactes (MFMT), deuxième passage vide",
   "steps":"MCP syncrust_ecrire_fichier {\"chemin\":\"r04/r03/g/a.txt\",\"contenu\":\"alpha\",\"mtime\":1700000000}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r03/g/sous/b.txt\",\"contenu\":\"bravo\",\"mtime\":1700000100}\nMCP syncrust_creer_profil {\"profil\":\"r04/r03/p.toml\",\"gauche\":\"r04/r03/g\",\"droite\":\"ftp://127.0.0.1:52121/r03\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-ftp\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r03/p.toml\"}\nMCP syncrust_lister {\"dossier\":\"serveurs_test/ftp/r03\"}\nMCP syncrust_plan {\"profil\":\"r04/r03/p.toml\"}\nMCP syncrust_lire_journal {\"chemin\":\"<journal du rapport>\"}",
   "att":"Exécution : code_retour 0, copies 2, dossiers_crees 1. serveurs_test/ftp/r03 contient a.txt (mtime 1700000000) et sous/b.txt (mtime 1700000100) ; aucun *.syncrust.tmp. Plan suivant vide. Le journal contient « FTP non chiffré » (information) et « Connexion ftp://127.0.0.1:52121 (utilisateur … ) », sans aucun mot de passe."},
  {"id":"R-04","s":"FTP","t":"FTP actif",
   "steps":"MCP syncrust_ecrire_fichier {\"chemin\":\"r04/r04/g/a.txt\",\"contenu\":\"actif\",\"mtime\":1700000000}\nMCP syncrust_creer_profil {\"profil\":\"r04/r04/p.toml\",\"gauche\":\"r04/r04/g\",\"droite\":\"ftp://127.0.0.1:52121/r04\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-ftp\",\"mode_ftp\":\"actif\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r04/p.toml\"}\nMCP syncrust_lister {\"dossier\":\"serveurs_test/ftp/r04\"}",
   "att":"code_retour 0, copies 1 ; a.txt présent côté serveur avec mtime 1700000000."},
  {"id":"R-05","s":"FTPS","t":"TLS explicite (ftpes) avec certificat épinglé",
   "steps":"MCP syncrust_ecrire_fichier {\"chemin\":\"r04/r05/g/a.txt\",\"contenu\":\"explicite\",\"mtime\":1700000000}\nMCP syncrust_creer_profil {\"profil\":\"r04/r05/p.toml\",\"gauche\":\"r04/r05/g\",\"droite\":\"ftpes://127.0.0.1:52121/r05\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-ftp\",\"empreinte_certificat\":\"<empreinte_certificat de R-00>\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r05/p.toml\"}\nMCP syncrust_lister {\"dossier\":\"serveurs_test/ftp/r05\"}",
   "att":"code_retour 0, copies 1, fichier présent côté serveur ; pas de ligne « FTP non chiffré » au journal."},
  {"id":"R-06","s":"FTPS","t":"TLS implicite (ftps) avec certificat épinglé",
   "steps":"MCP syncrust_ecrire_fichier {\"chemin\":\"r04/r06/g/a.txt\",\"contenu\":\"implicite\",\"mtime\":1700000000}\nMCP syncrust_creer_profil {\"profil\":\"r04/r06/p.toml\",\"gauche\":\"r04/r06/g\",\"droite\":\"ftps://127.0.0.1:52990/r06\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-ftp\",\"empreinte_certificat\":\"<empreinte_certificat de R-00>\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r06/p.toml\"}",
   "att":"code_retour 0, copies 1."},
  {"id":"R-07","s":"FTPS","t":"Certificat auto-signé sans épinglage, puis empreinte fausse : refus",
   "steps":"MCP syncrust_creer_profil {\"profil\":\"r04/r07/p.toml\",\"gauche\":\"r04/r05/g\",\"droite\":\"ftpes://127.0.0.1:52121/r07\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-ftp\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r07/p.toml\"}\nMCP syncrust_creer_profil {\"profil\":\"r04/r07/q.toml\",\"gauche\":\"r04/r05/g\",\"droite\":\"ftpes://127.0.0.1:52121/r07\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-ftp\",\"empreinte_certificat\":\"0000000000000000000000000000000000000000000000000000000000000000\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r07/q.toml\"}\nMCP syncrust_lister {\"dossier\":\"serveurs_test/ftp\"}",
   "att":"Deux erreurs (code 2) avant tout scan : « certificat non approuvé par le système… épinglez son empreinte » (l'empreinte reçue est citée), puis « empreinte du certificat différente de l'empreinte imposée ». Aucun dossier r07 côté serveur."},
  {"id":"R-08","s":"FTPS","t":"Serveur exigeant TLS, profil en clair : refus clair",
   "steps":"MCP syncrust_serveurs_test_configurer {\"protocole\":\"ftp\",\"exiger_tls\":true}\nMCP syncrust_executer {\"profil\":\"r04/r03/p.toml\"}\nMCP syncrust_serveurs_test_configurer {}",
   "att":"Erreur de connexion claire (le serveur refuse l'authentification sans TLS), code 2, aucun mot de passe dans le message ni le journal. Après la remise à zéro, R-03 refonctionne."},
  {"id":"R-09","s":"FTP","t":"Miroir : suppression distante propagée ; garde-fou si la source est vidée",
   "steps":"MCP syncrust_creer_profil {\"profil\":\"r04/r03/m.toml\",\"gauche\":\"r04/r03/g\",\"droite\":\"ftp://127.0.0.1:52121/r03\",\"mode\":\"miroir\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-ftp\"}}}}\nMCP syncrust_supprimer {\"chemin\":\"r04/r03/g/a.txt\"}\nMCP syncrust_executer {\"profil\":\"r04/r03/m.toml\"}\nMCP syncrust_supprimer {\"chemin\":\"r04/r03/g/sous\"}\nMCP syncrust_executer {\"profil\":\"r04/r03/m.toml\"}\nMCP syncrust_lister {\"dossier\":\"serveurs_test/ftp/r03\"}",
   "att":"Première exécution : suppressions 1, a.txt absent côté serveur. Seconde (source vide) : abandon par le garde-fou, code 3, sous/b.txt toujours présent côté serveur."},
  {"id":"R-10","s":"FTP","t":"Noms Unicode et espaces, aller-retour",
   "steps":"MCP syncrust_ecrire_fichier {\"chemin\":\"r04/r10/g/été à Sète.txt\",\"contenu\":\"é\",\"mtime\":1700000000}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r10/g/日本/ファイル.txt\",\"contenu\":\"j\",\"mtime\":1700000000}\nMCP syncrust_creer_profil {\"profil\":\"r04/r10/p.toml\",\"gauche\":\"r04/r10/g\",\"droite\":\"ftp://127.0.0.1:52121/r10\",\"mode\":\"miroir\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-ftp\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r10/p.toml\"}\nMCP syncrust_lister {\"dossier\":\"serveurs_test/ftp/r10\"}\nMCP syncrust_plan {\"profil\":\"r04/r10/p.toml\"}",
   "att":"code_retour 0 ; noms identiques côté serveur ; plan suivant vide."},
  {"id":"R-11","s":"Dates","t":"Serveur sans MLSD : LIST + MDTM, deuxième passage vide",
   "steps":"MCP syncrust_serveurs_test_configurer {\"protocole\":\"ftp\",\"sans_mlsd\":true}\nMCP syncrust_plan {\"profil\":\"r04/r10/p.toml\"}\nMCP syncrust_creer_profil {\"profil\":\"r04/r10/l.toml\",\"gauche\":\"r04/r10/g\",\"droite\":\"ftp://127.0.0.1:52121/r10\",\"mode\":\"miroir\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-ftp\",\"mdtm_par_fichier\":false}}}}\nMCP syncrust_plan {\"profil\":\"r04/r10/l.toml\"}\nMCP syncrust_serveurs_test_configurer {}",
   "att":"Avec MDTM : plan vide. Sans MDTM (LIST seul, dates à la minute) : plan vide aussi (tailles égales : identique présumé), avec un avertissement « dates distantes approximatives »."},
  {"id":"R-12","s":"Dates","t":"Serveur sans MFMT : table des dates",
   "steps":"MCP syncrust_serveurs_test_configurer {\"protocole\":\"ftp\",\"sans_mfmt\":true}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r12/g/a.txt\",\"contenu\":\"a\",\"mtime\":1700000000}\nMCP syncrust_creer_profil {\"profil\":\"r04/r12/p.toml\",\"gauche\":\"r04/r12/g\",\"droite\":\"ftp://127.0.0.1:52121/r12\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-ftp\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r12/p.toml\"}\nMCP syncrust_lister {\"dossier\":\"r04/r12\"}\nMCP syncrust_plan {\"profil\":\"r04/r12/p.toml\"}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r12/g/a.txt\",\"contenu\":\"a2\",\"mtime\":1700005000}\nMCP syncrust_plan {\"profil\":\"r04/r12/p.toml\"}\nMCP syncrust_serveurs_test_configurer {}",
   "att":"Exécution : copies 1, dates_non_posees 1, avertissement « dates non posées : comparaison par la table des dates ». r04/r12 contient p.dates_distantes.json. Plan suivant vide. Après modification locale : le plan copie a.txt."},
  {"id":"R-13","s":"Dates","t":"Serveur qui donne l'heure locale : détection et correction",
   "steps":"MCP syncrust_serveurs_test_configurer {\"protocole\":\"ftp\",\"decalage_dates_s\":3600}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r13/g/a.txt\",\"contenu\":\"a\",\"mtime\":1700000000}\nMCP syncrust_creer_profil {\"profil\":\"r04/r13/p.toml\",\"gauche\":\"r04/r13/g\",\"droite\":\"ftp://127.0.0.1:52121/r13\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-ftp\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r13/p.toml\"}\nMCP syncrust_creer_profil {\"profil\":\"r04/r13/q.toml\",\"gauche\":\"r04/r13/g\",\"droite\":\"ftp://127.0.0.1:52121/r13\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-ftp\",\"decalage_dates_s\":3600}}}}\nMCP syncrust_plan {\"profil\":\"r04/r13/q.toml\"}\nMCP syncrust_serveurs_test_configurer {}",
   "att":"Première exécution : avertissement de relecture qui signale un écart de 3600 s et propose decalage_dates_s. Avec decalage_dates_s = 3600 : plan vide."},
  {"id":"R-14","s":"Reprise","t":"FTP : coupure pendant l'envoi, reprise dans la même exécution",
   "steps":"MCP syncrust_ecrire_fichier {\"chemin\":\"r04/r14/g/gros.bin\",\"contenu\":\"<5 Mio : répéter 'abcdefghij' 524288 fois>\",\"mtime\":1700000000}\nMCP syncrust_serveurs_test_configurer {\"protocole\":\"ftp\",\"couper_apres_octets\":2000000,\"une_fois\":true}\nMCP syncrust_creer_profil {\"profil\":\"r04/r14/p.toml\",\"gauche\":\"r04/r14/g\",\"droite\":\"ftp://127.0.0.1:52121/r14\",\"mode\":\"sauvegarde\",\"options\":{\"copie\":{\"verifier\":true},\"distant\":{\"droite\":{\"identifiant\":\"test-ftp\",\"pause_s\":1}}}}\nMCP syncrust_executer {\"profil\":\"r04/r14/p.toml\"}\nMCP syncrust_lister {\"dossier\":\"serveurs_test/ftp/r14\"}\nMCP syncrust_serveurs_test_configurer {}",
   "att":"code_retour 0, copies 1, reprises 1, octets_repris ≈ 2 000 000, reconnexions 1, verifications_echouees 0. gros.bin a la bonne taille ; aucun gros.bin.syncrust.tmp."},
  {"id":"R-15","s":"Reprise","t":"FTP : envoi interrompu, reprise à l'exécution suivante, ancien fichier jamais tronqué",
   "steps":"MCP syncrust_executer {\"profil\":\"r04/r14/p.toml\"}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r14/g/gros.bin\",\"contenu\":\"<5 Mio : répéter 'ABCDEFGHIJ' 524288 fois>\",\"mtime\":1700009000}\nMCP syncrust_serveurs_test_configurer {\"protocole\":\"ftp\",\"couper_apres_octets\":3000000,\"une_fois\":false}\nMCP syncrust_creer_profil {\"profil\":\"r04/r14/q.toml\",\"gauche\":\"r04/r14/g\",\"droite\":\"ftp://127.0.0.1:52121/r14\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-ftp\",\"essais\":0}}}}\nMCP syncrust_executer {\"profil\":\"r04/r14/q.toml\"}\nMCP syncrust_lister {\"dossier\":\"serveurs_test/ftp/r14\"}\nMCP syncrust_serveurs_test_configurer {}\nMCP syncrust_executer {\"profil\":\"r04/r14/q.toml\"}\nMCP syncrust_lister {\"dossier\":\"serveurs_test/ftp/r14\"}",
   "att":"Exécution coupée : erreur sur gros.bin (code 2). Côté serveur : gros.bin a toujours l'ANCIEN contenu (taille complète, mtime 1700000000) et gros.bin.syncrust.tmp fait environ 3 000 000 octets. Exécution suivante : code 0, reprises 1, octets_repris ≈ 3 000 000 ; gros.bin a le nouveau mtime (1700009000) ; plus de temporaire."},
  {"id":"R-16","s":"Reprise","t":"Téléchargement coupé (gauche FTP vers droite locale), puis repris",
   "steps":"MCP syncrust_creer_profil {\"profil\":\"r04/r16/p.toml\",\"gauche\":\"ftp://127.0.0.1:52121/r14\",\"droite\":\"r04/r16/d\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"gauche\":{\"identifiant\":\"test-ftp\",\"pause_s\":1}}}}\nMCP syncrust_serveurs_test_configurer {\"protocole\":\"ftp\",\"couper_apres_octets\":1500000,\"une_fois\":true}\nMCP syncrust_executer {\"profil\":\"r04/r16/p.toml\"}\nMCP syncrust_lister {\"dossier\":\"r04/r16/d\"}\nMCP syncrust_serveurs_test_configurer {}",
   "att":"code_retour 0, reprises 1 ; r04/r16/d/gros.bin a la taille et le mtime (1700009000) du fichier du serveur ; aucun temporaire local."},
  {"id":"R-17","s":"Versions","t":"Versions $SRV$ côté serveur et purge",
   "steps":"MCP syncrust_ecrire_fichier {\"chemin\":\"r04/r17/g/a.txt\",\"contenu\":\"v1\",\"mtime\":1700000000}\nMCP syncrust_creer_profil {\"profil\":\"r04/r17/p.toml\",\"gauche\":\"r04/r17/g\",\"droite\":\"sftp://127.0.0.1:52222/r17\",\"mode\":\"miroir\",\"options\":{\"versions\":{\"droite\":true,\"max_versions\":2},\"distant\":{\"droite\":{\"identifiant\":\"test-sftp\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r17/p.toml\"}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r17/g/a.txt\",\"contenu\":\"v2\",\"mtime\":1700001000}\nMCP syncrust_executer {\"profil\":\"r04/r17/p.toml\"}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r17/g/a.txt\",\"contenu\":\"v3\",\"mtime\":1700002000}\nMCP syncrust_executer {\"profil\":\"r04/r17/p.toml\"}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r17/g/a.txt\",\"contenu\":\"v4\",\"mtime\":1700003000}\nMCP syncrust_executer {\"profil\":\"r04/r17/p.toml\"}\nMCP syncrust_supprimer {\"chemin\":\"r04/r17/g/a.txt\"}\nMCP syncrust_executer {\"profil\":\"r04/r17/p.toml\"}\nMCP syncrust_lister {\"dossier\":\"serveurs_test/sftp/r17\"}",
   "att":"Le premier passage mémorise la clé d'hôte (avertissement, code 1 ; voir R-20). Ensuite, chaque remplacement crée une version dans serveurs_test/sftp/r17/$SRV$. Après la suppression, a.txt est absent et $SRV$ contient au plus 2 versions (les plus récentes). Le scan suivant ignore $SRV$ (plan vide)."},
  {"id":"R-18","s":"Atomicité","t":"Serveur qui refuse le renommage écrasant : remplacement par mise de côté",
   "steps":"MCP syncrust_serveurs_test_configurer {\"protocole\":\"tous\",\"refuser_renommage_ecrasant\":true,\"sans_posix_rename\":true}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r03/g/c.txt\",\"contenu\":\"c1\",\"mtime\":1700000000}\nMCP syncrust_executer {\"profil\":\"r04/r03/p.toml\"}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r03/g/c.txt\",\"contenu\":\"c2 plus long\",\"mtime\":1700001000}\nMCP syncrust_executer {\"profil\":\"r04/r03/p.toml\"}\nMCP syncrust_lister {\"dossier\":\"serveurs_test/ftp/r03\"}\nMCP syncrust_serveurs_test_configurer {}",
   "att":"Les deux exécutions : code 0. c.txt a le contenu et la date de c2 ; aucun c.txt.syncrust.tmp ni c.txt.ancien.syncrust.tmp."},
  {"id":"R-19","s":"Secrets","t":"Mauvais mot de passe : erreur claire, aucune fuite",
   "steps":"MCP syncrust_secret_definir {\"nom\":\"faux-ftp\",\"utilisateur\":\"<utilisateur ftp de R-00>\",\"mot_de_passe\":\"MotDePasseFaux-4242\"}\nMCP syncrust_creer_profil {\"profil\":\"r04/r19/p.toml\",\"gauche\":\"r04/r03/g\",\"droite\":\"ftp://127.0.0.1:52121/r19\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"faux-ftp\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r19/p.toml\"}\nMCP syncrust_lire_journal {\"chemin\":\"<journal de l'échec>\"}\nMCP syncrust_creer_profil {\"profil\":\"r04/r19/q.toml\",\"gauche\":\"r04/r03/g\",\"droite\":\"ftp://127.0.0.1:52121/r19\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"inexistant\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r19/q.toml\"}",
   "att":"Premier : erreur d'authentification avant le scan (code 2), journal terminé par « Fin (échec) ». Le texte MotDePasseFaux-4242 n'apparaît ni dans la réponse, ni dans le rapport, ni dans le journal. Second : « secret introuvable : inexistant » avant toute connexion."},
  {"id":"R-20","s":"SFTP","t":"Premier contact réel : clé d'hôte mémorisée (TOFU)",
   "steps":"MCP syncrust_hotes_lister {}\nMCP syncrust_hote_oublier {\"hote\":\"[127.0.0.1]:52222\"}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r20/g/a.txt\",\"contenu\":\"sftp\",\"mtime\":1700000000}\nMCP syncrust_creer_profil {\"profil\":\"r04/r20/p.toml\",\"gauche\":\"r04/r20/g\",\"droite\":\"sftp://127.0.0.1:52222/r20\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-sftp\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r20/p.toml\"}\nMCP syncrust_hotes_lister {}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r20/g/b.txt\",\"contenu\":\"b\",\"mtime\":1700000000}\nMCP syncrust_executer {\"profil\":\"r04/r20/p.toml\"}",
   "att":"Première exécution : code 1, avertissement « clé d'hôte de [127.0.0.1]:52222 mémorisée : SHA256:… » (empreinte = celle de R-00), cles_hote_memorisees 1, a.txt côté serveur avec mtime 1700000000. hotes_lister contient l'hôte. Deuxième exécution : code 0, sans avertissement."},
  {"id":"R-21","s":"SFTP","t":"Premier contact en simulation et en plan : accepté, non mémorisé, rien écrit",
   "steps":"MCP syncrust_hote_oublier {\"hote\":\"[127.0.0.1]:52222\"}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r20/g/c.txt\",\"contenu\":\"c\",\"mtime\":1700000000}\nMCP syncrust_executer {\"profil\":\"r04/r20/p.toml\",\"simulation\":true}\nMCP syncrust_plan {\"profil\":\"r04/r20/p.toml\"}\nMCP syncrust_hotes_lister {}\nMCP syncrust_lister {\"dossier\":\"serveurs_test/sftp/r20\"}",
   "att":"Simulation : copies 1, avertissement « clé d'hôte … non mémorisée (simulation) : SHA256:… ». Plan : copie de c.txt, même avertissement. hotes_lister ne contient PAS l'hôte ; c.txt absent côté serveur."},
  {"id":"R-22","s":"SFTP","t":"Clé d'hôte changée : refus net, puis oubli",
   "steps":"MCP syncrust_executer {\"profil\":\"r04/r20/p.toml\"}\nMCP syncrust_serveurs_test_regenerer {\"objet\":\"cle_hote\"}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r20/g/d.txt\",\"contenu\":\"d\",\"mtime\":1700000000}\nMCP syncrust_executer {\"profil\":\"r04/r20/p.toml\"}\nMCP syncrust_executer {\"profil\":\"r04/r20/p.toml\",\"simulation\":true}\nMCP syncrust_lister {\"dossier\":\"serveurs_test/sftp/r20\"}\nMCP syncrust_hote_oublier {\"hote\":\"[127.0.0.1]:52222\"}\nMCP syncrust_executer {\"profil\":\"r04/r20/p.toml\"}",
   "att":"Première exécution : mémorise (code 1). Après la régénération : exécution réelle ET simulation refusées (code 2), message « la clé d'hôte de [127.0.0.1]:52222 a changé (connue : SHA256:A…, reçue : SHA256:B…) » ; d.txt absent côté serveur. Après l'oubli : mémorisation de la nouvelle clé, d.txt copié."},
  {"id":"R-23","s":"SFTP","t":"Empreinte imposée (juste ou fausse) et premier_contact = refuser",
   "steps":"MCP syncrust_hote_oublier {\"hote\":\"[127.0.0.1]:52222\"}\nMCP syncrust_serveurs_test_etat {}\nMCP syncrust_creer_profil {\"profil\":\"r04/r23/p.toml\",\"gauche\":\"r04/r20/g\",\"droite\":\"sftp://127.0.0.1:52222/r23\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-sftp\",\"cle_hote\":\"<empreinte_cle_hote actuelle>\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r23/p.toml\"}\nMCP syncrust_hotes_lister {}\nMCP syncrust_creer_profil {\"profil\":\"r04/r23/q.toml\",\"gauche\":\"r04/r20/g\",\"droite\":\"sftp://127.0.0.1:52222/r23\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-sftp\",\"cle_hote\":\"SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r23/q.toml\"}\nMCP syncrust_creer_profil {\"profil\":\"r04/r23/r.toml\",\"gauche\":\"r04/r20/g\",\"droite\":\"sftp://127.0.0.1:52222/r23\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-sftp\",\"premier_contact\":\"refuser\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r23/r.toml\"}",
   "att":"Empreinte juste : code 0, sans avertissement de mémorisation ; hotes_lister reste vide. Empreinte fausse : refus (code 2). premier_contact = refuser (hôte inconnu) : refus « hôte inconnu », code 2."},
  {"id":"R-24","s":"SFTP","t":"Authentification par clé ed25519 chiffrée (phrase dans le coffre) ; phrase fausse",
   "steps":"MCP syncrust_creer_profil {\"profil\":\"r04/r24/p.toml\",\"gauche\":\"r04/r20/g\",\"droite\":\"sftp://127.0.0.1:52222/r24\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-sftp\",\"cle_privee\":\"serveurs_test/cles/client_ed25519\",\"phrase_cle\":\"test-sftp-phrase\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r24/p.toml\"}\nMCP syncrust_secret_definir {\"nom\":\"phrase-fausse\",\"utilisateur\":\"x\",\"mot_de_passe\":\"PhraseFausse-777\"}\nMCP syncrust_creer_profil {\"profil\":\"r04/r24/q.toml\",\"gauche\":\"r04/r20/g\",\"droite\":\"sftp://127.0.0.1:52222/r24\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-sftp\",\"cle_privee\":\"serveurs_test/cles/client_ed25519\",\"phrase_cle\":\"phrase-fausse\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r24/q.toml\"}",
   "att":"Clé + bonne phrase : code 0 ou 1 (mémorisation éventuelle), fichiers copiés ; le journal indique « authentification par clé ed25519 ». Phrase fausse : erreur « phrase de passe de la clé incorrecte » avant toute authentification, code 2 ; PhraseFausse-777 absent de la réponse et du journal."},
  {"id":"R-25","s":"SFTP","t":"Clés RSA (chiffrée) et ECDSA",
   "steps":"MCP syncrust_creer_profil {\"profil\":\"r04/r25/rsa.toml\",\"gauche\":\"r04/r20/g\",\"droite\":\"sftp://127.0.0.1:52222/r25a\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-sftp\",\"cle_privee\":\"serveurs_test/cles/client_rsa\",\"phrase_cle\":\"test-sftp-phrase\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r25/rsa.toml\"}\nMCP syncrust_creer_profil {\"profil\":\"r04/r25/ec.toml\",\"gauche\":\"r04/r20/g\",\"droite\":\"sftp://127.0.0.1:52222/r25b\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-sftp\",\"cle_privee\":\"serveurs_test/cles/client_ecdsa\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r25/ec.toml\"}",
   "att":"Les deux : code 0, fichiers copiés ; journal « authentification par clé rsa-sha2-… » puis « ecdsa-sha2-nistp256 »."},
  {"id":"R-26","s":"Dates","t":"SFTP : dates exactes (SETSTAT) ; serveur sans SETSTAT : table",
   "steps":"MCP syncrust_lister {\"dossier\":\"serveurs_test/sftp/r20\"}\nMCP syncrust_serveurs_test_configurer {\"protocole\":\"sftp\",\"sans_setstat\":true}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r26/g/a.txt\",\"contenu\":\"a\",\"mtime\":1700000000}\nMCP syncrust_creer_profil {\"profil\":\"r04/r26/p.toml\",\"gauche\":\"r04/r26/g\",\"droite\":\"sftp://127.0.0.1:52222/r26\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-sftp\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r26/p.toml\"}\nMCP syncrust_plan {\"profil\":\"r04/r26/p.toml\"}\nMCP syncrust_serveurs_test_configurer {}",
   "att":"r20 : chaque fichier a le mtime de sa source. Sans SETSTAT : dates_non_posees 1, avertissement, plan suivant vide (table)."},
  {"id":"R-27","s":"Synchro","t":"Synchro bidirectionnelle locale ↔ SFTP : modifications, suppressions propagées, conflit",
   "steps":"MCP syncrust_ecrire_fichier {\"chemin\":\"r04/r27/g/a.txt\",\"contenu\":\"a\",\"mtime\":1700000000}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r27/g/b.txt\",\"contenu\":\"b\",\"mtime\":1700000000}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r27/g/c.txt\",\"contenu\":\"c\",\"mtime\":1700000000}\nMCP syncrust_creer_profil {\"profil\":\"r04/r27/p.toml\",\"gauche\":\"r04/r27/g\",\"droite\":\"sftp://127.0.0.1:52222/r27\",\"mode\":\"synchro\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-sftp\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r27/p.toml\"}\nMCP syncrust_ecrire_fichier {\"chemin\":\"serveurs_test/sftp/r27/a.txt\",\"contenu\":\"a modifié serveur\",\"mtime\":1700005000}\nMCP syncrust_supprimer {\"chemin\":\"serveurs_test/sftp/r27/b.txt\"}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r27/g/c.txt\",\"contenu\":\"c gauche\",\"mtime\":1700006000}\nMCP syncrust_ecrire_fichier {\"chemin\":\"serveurs_test/sftp/r27/c.txt\",\"contenu\":\"c droite!\",\"mtime\":1700006500}\nMCP syncrust_plan {\"profil\":\"r04/r27/p.toml\"}\nMCP syncrust_executer {\"profil\":\"r04/r27/p.toml\"}\nMCP syncrust_lister {\"dossier\":\"r04/r27/g\"}\nMCP syncrust_etat {\"profil\":\"r04/r27/p.toml\"}",
   "att":"Plan : a.txt copié droite → gauche, b.txt supprimé à gauche, c.txt en conflit (modifié des deux côtés). Exécution : code 1 (conflit). r04/r27/g : a.txt = « a modifié serveur » (mtime 1700005000), b.txt absent, c.txt inchangé (« c gauche »). L'état de base contient a.txt et ne contient plus b.txt."},
  {"id":"R-28","s":"Synchro","t":"Distant ↔ distant (gauche FTPS implicite, droite SFTP)",
   "steps":"MCP syncrust_creer_profil {\"profil\":\"r04/r28/p.toml\",\"gauche\":\"ftps://127.0.0.1:52990/r10\",\"droite\":\"sftp://127.0.0.1:52222/r28\",\"mode\":\"sauvegarde\",\"options\":{\"dossier_etat\":\"r04/r28\",\"distant\":{\"gauche\":{\"identifiant\":\"test-ftp\",\"empreinte_certificat\":\"<empreinte_certificat>\"},\"droite\":{\"identifiant\":\"test-sftp\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r28/p.toml\"}\nMCP syncrust_lister {\"dossier\":\"serveurs_test/sftp/r28\"}\nMCP syncrust_plan {\"profil\":\"r04/r28/p.toml\"}",
   "att":"code 0 ou 1 (mémorisation) ; serveurs_test/sftp/r28 contient les fichiers Unicode de R-10 avec leurs dates ; plan suivant vide."},
  {"id":"R-29","s":"Reprise","t":"SFTP : coupure dans l'exécution (envoi) et d'une exécution à l'autre (téléchargement)",
   "steps":"MCP syncrust_serveurs_test_configurer {\"protocole\":\"sftp\",\"couper_apres_octets\":2500000,\"une_fois\":true}\nMCP syncrust_creer_profil {\"profil\":\"r04/r29/p.toml\",\"gauche\":\"r04/r14/g\",\"droite\":\"sftp://127.0.0.1:52222/r29\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-sftp\",\"pause_s\":1}}}}\nMCP syncrust_executer {\"profil\":\"r04/r29/p.toml\"}\nMCP syncrust_creer_profil {\"profil\":\"r04/r29/q.toml\",\"gauche\":\"sftp://127.0.0.1:52222/r29\",\"droite\":\"r04/r29/d\",\"mode\":\"sauvegarde\",\"options\":{\"distant\":{\"gauche\":{\"identifiant\":\"test-sftp\",\"essais\":0}}}}\nMCP syncrust_serveurs_test_configurer {\"protocole\":\"sftp\",\"couper_apres_octets\":1000000,\"une_fois\":false}\nMCP syncrust_executer {\"profil\":\"r04/r29/q.toml\"}\nMCP syncrust_lister {\"dossier\":\"r04/r29/d\"}\nMCP syncrust_serveurs_test_configurer {}\nMCP syncrust_executer {\"profil\":\"r04/r29/q.toml\"}\nMCP syncrust_lister {\"dossier\":\"r04/r29/d\"}",
   "att":"Envoi : code 0 (ou 1 si mémorisation), reprises 1. Téléchargement coupé : code 2, r04/r29/d ne contient que gros.bin.syncrust.tmp (environ 1 Mo), pas de gros.bin. Relance : code 0, reprises 1, octets_repris ≈ 1 000 000, gros.bin complet avec le mtime de la source, aucun temporaire."},
  {"id":"R-30","s":"Vérification","t":"Corruption simulée à l'écriture : la vérification la détecte et recommence",
   "steps":"MCP syncrust_serveurs_test_configurer {\"protocole\":\"sftp\",\"corrompre_une_ecriture\":true}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r30/g/a.bin\",\"contenu\":\"contenu à vérifier 0123456789\",\"mtime\":1700000000}\nMCP syncrust_creer_profil {\"profil\":\"r04/r30/p.toml\",\"gauche\":\"r04/r30/g\",\"droite\":\"sftp://127.0.0.1:52222/r30\",\"mode\":\"sauvegarde\",\"options\":{\"copie\":{\"verifier\":true,\"essais\":2,\"pause_s\":0},\"distant\":{\"droite\":{\"identifiant\":\"test-sftp\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r30/p.toml\"}\nMCP syncrust_serveurs_test_configurer {}",
   "att":"Copie réussie (verifications_echouees 0) ; journal « Vérification de a.bin échouée (tentative 1/3) » puis « réussie à la tentative 2 » ; contenu côté serveur identique à la source."},
  {"id":"R-31","s":"Comparaison","t":"methode_lente à distance : même taille et même date, contenu différent",
   "steps":"MCP syncrust_ecrire_fichier {\"chemin\":\"r04/r31/g/a.txt\",\"contenu\":\"AAAA\",\"mtime\":1700000000}\nMCP syncrust_creer_profil {\"profil\":\"r04/r31/p.toml\",\"gauche\":\"r04/r31/g\",\"droite\":\"sftp://127.0.0.1:52222/r31\",\"mode\":\"sauvegarde\",\"options\":{\"decisions\":{\"methode_lente\":true},\"distant\":{\"droite\":{\"identifiant\":\"test-sftp\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r31/p.toml\"}\nMCP syncrust_ecrire_fichier {\"chemin\":\"serveurs_test/sftp/r31/a.txt\",\"contenu\":\"BBBB\",\"mtime\":1700000000}\nMCP syncrust_plan {\"profil\":\"r04/r31/p.toml\"}",
   "att":"Le plan contient la copie de a.txt (contenu différent à date et taille égales)."},
  {"id":"R-32","s":"Filtres","t":"Filtres, tailles et miroir distant : l'exclu n'est jamais supprimé",
   "steps":"MCP syncrust_ecrire_fichier {\"chemin\":\"r04/r32/g/garde.txt\",\"contenu\":\"g\",\"mtime\":1700000000}\nMCP syncrust_ecrire_fichier {\"chemin\":\"serveurs_test/sftp/r32/exclu.tmp\",\"contenu\":\"serveur\",\"mtime\":1700000000}\nMCP syncrust_ecrire_fichier {\"chemin\":\"serveurs_test/sftp/r32/Archives/x.txt\",\"contenu\":\"x\",\"mtime\":1700000000}\nMCP syncrust_creer_profil {\"profil\":\"r04/r32/p.toml\",\"gauche\":\"r04/r32/g\",\"droite\":\"sftp://127.0.0.1:52222/r32\",\"mode\":\"miroir\",\"options\":{\"exclusions\":[\"*.tmp\",\"Archives\"],\"distant\":{\"droite\":{\"identifiant\":\"test-sftp\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r32/p.toml\"}\nMCP syncrust_lister {\"dossier\":\"serveurs_test/sftp/r32\"}",
   "att":"code 0 ; garde.txt copié ; exclu.tmp et Archives/x.txt toujours présents côté serveur (ni supprimés, ni signalés en erreur)."},
  {"id":"R-33","s":"Sécurité","t":"Lien symbolique côté serveur ignoré, jamais suivi ; collision de casse",
   "steps":"MCP syncrust_ecrire_fichier {\"chemin\":\"r04/r33/hors/secret.txt\",\"contenu\":\"ne doit pas sortir\"}\nMCP syncrust_creer_lien {\"chemin\":\"serveurs_test/sftp/r33/lien\",\"cible\":\"../r20\",\"type\":\"symbolique_dossier\"}\nMCP syncrust_ecrire_fichier {\"chemin\":\"serveurs_test/sftp/r33/A.txt\",\"contenu\":\"A\"}\nMCP syncrust_ecrire_fichier {\"chemin\":\"serveurs_test/sftp/r33/a.txt\",\"contenu\":\"a\"}\nMCP syncrust_creer_profil {\"profil\":\"r04/r33/p.toml\",\"gauche\":\"sftp://127.0.0.1:52222/r33\",\"droite\":\"r04/r33/d\",\"mode\":\"miroir\",\"options\":{\"distant\":{\"gauche\":{\"identifiant\":\"test-sftp\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r33/p.toml\"}\nMCP syncrust_lister {\"dossier\":\"r04/r33/d\"}",
   "att":"Avertissements « lien ignoré : lien » et « collision de casse : A.txt / a.txt, ignorés ». r04/r33/d ne contient ni lien, ni le contenu de r20, ni A.txt ni a.txt. (Sur NTFS insensible à la casse, la seconde écriture remplace la première : si un seul fichier existe, l'attendu se limite au lien ; la collision est couverte par les tests automatiques.)"},
  {"id":"R-34","s":"Simulation","t":"Simulation distante étanche : rien d'écrit côté serveur, ni dans data, ni table, ni registre",
   "steps":"MCP syncrust_ecrire_fichier {\"chemin\":\"r04/r34/g/a.txt\",\"contenu\":\"a\",\"mtime\":1700000000}\nMCP syncrust_creer_profil {\"profil\":\"r04/r34/p.toml\",\"gauche\":\"r04/r34/g\",\"droite\":\"ftp://127.0.0.1:52121/r34\",\"mode\":\"miroir\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-ftp\"}}}}\nMCP syncrust_executer {\"profil\":\"r04/r34/p.toml\",\"simulation\":true}\nMCP syncrust_lister {\"dossier\":\"serveurs_test/ftp\"}\nMCP syncrust_lister {\"dossier\":\"r04/r34\"}",
   "att":"Simulation : copies 1, dossiers_crees 1. Aucun dossier r34 côté serveur ; r04/r34 ne contient que g, p.toml et le journal (pas de .dates_distantes.json, .reprise.json ni .etat.json)."},
  {"id":"R-35","s":"Connexion","t":"Connexion perdue définitivement : abandon, code 3, état non enregistré",
   "steps":"MCP syncrust_ecrire_fichier {\"chemin\":\"r04/r35/g/a.bin\",\"contenu\":\"<2 Mio>\",\"mtime\":1700000000}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r04/r35/g/b.txt\",\"contenu\":\"b\",\"mtime\":1700000000}\nMCP syncrust_creer_profil {\"profil\":\"r04/r35/p.toml\",\"gauche\":\"r04/r35/g\",\"droite\":\"sftp://127.0.0.1:52222/r35\",\"mode\":\"synchro\",\"options\":{\"distant\":{\"droite\":{\"identifiant\":\"test-sftp\",\"essais\":1,\"pause_s\":1}}}}\nMCP syncrust_serveurs_test_configurer {\"protocole\":\"sftp\",\"couper_apres_octets\":500000,\"une_fois\":false,\"refuser_connexions_apres_coupure\":true}\nMCP syncrust_executer {\"profil\":\"r04/r35/p.toml\"}\nMCP syncrust_lister {\"dossier\":\"r04/r35\"}\nMCP syncrust_serveurs_test_configurer {}",
   "att":"abandon « connexion perdue avec sftp://127.0.0.1:52222 : exécution interrompue », code 3, nombre d'actions non exécutées au journal ; pas de p.etat.json dans r04/r35."},
  {"id":"R-36","s":"Non-régression","t":"Profil v0.3 local inchangé",
   "steps":"MCP syncrust_ecrire_fichier {\"chemin\":\"r04/r36/g/a.txt\",\"contenu\":\"a\",\"mtime\":1700000000}\nMCP syncrust_creer_profil {\"profil\":\"r04/r36/p.toml\",\"gauche\":\"r04/r36/g\",\"droite\":\"r04/r36/d\",\"mode\":\"miroir\"}\nMCP syncrust_executer {\"profil\":\"r04/r36/p.toml\"}\nMCP syncrust_lister {\"dossier\":\"r04/r36\"}",
   "att":"code 0, copies 1 ; p.toml ne contient aucune section [distant] ; journal sans ligne de connexion."},
  {"id":"R-37","s":"Nettoyage","t":"Arrêter les serveurs et nettoyer",
   "steps":"MCP syncrust_serveurs_test_arreter {}\nMCP syncrust_hote_oublier {\"hote\":\"[127.0.0.1]:52222\"}\nMCP syncrust_secret_supprimer {\"nom\":\"faux-ftp\"}\nMCP syncrust_secret_supprimer {\"nom\":\"phrase-fausse\"}\nMCP syncrust_supprimer {\"chemin\":\"r04\"}\nMCP syncrust_supprimer {\"chemin\":\"serveurs_test\"}",
   "att":"Aucune erreur ; serveurs arrêtés ; r04 et serveurs_test supprimés (les comptes de test seront recréés au prochain démarrage)."}
 ]
}
```

Notes pour le Testeur :
- **Contenus volumineux** (R-14, R-15, R-35) : `syncrust_ecrire_fichier` reçoit une chaîne. Le lot F ajoute à l'outil un paramètre facultatif `repeter: n` (contenu répété n fois, borné à 64 Mio, confiné) pour produire un fichier de plusieurs Mio sans envoyer la chaîne entière. Les étapes notées `<5 Mio : …>` s'écrivent alors `{"contenu":"abcdefghij","repeter":524288}`.
- **Attendus** : à vérifier contre le vrai binaire avant livraison (AGENTS.md §4).
- **Validation réelle hors MCP** (facultative, utilisateur) : un vrai serveur (NAS en SFTP, serveur FTPS d'un hébergeur) pour confirmer la reprise de session TLS sur le canal de données, la validation par le magasin Windows (certificat d'une vraie AC) et les formats LIST réels (R4).

### 11.5 Invariants v0.4 (à reporter dans ARCHITECTURE.md par le lot F)

- Un profil sans URL suit exactement le chemin v0.3.
- Aucun mot de passe ni phrase de passe dans une URL, le journal, le rapport, un message d'erreur ou une sortie MCP. Une URL avec identifiants est refusée.
- Côté distant, le fichier final n'est jamais tronqué : temporaire, mise de côté ou version, renommage. Une mise de côté orpheline est vue comme le fichier lui-même, et restaurée en exécution réelle seulement.
- Clé d'hôte : mémorisée au premier contact en exécution réelle seulement ; une clé changée est refusée dans tous les contextes, avant toute authentification.
- FTPS : certificat validé par le système, ou épinglé ; jamais « tout accepter » ; jamais de repli en clair après `AUTH TLS` ou `PROT P`.
- Simulation et plan : connexion et lecture seulement. Aucune écriture distante ; aucune écriture locale hors du journal (ni hôtes connus, ni table des dates, ni registre de reprise, ni état).
- Les noms distants invalides, en collision de casse ou passant par un lien sont ignorés avec un avertissement ; leur dossier parent n'est jamais supprimé comme orphelin.
- MCP : seuls les serveurs de test (ports exacts) et les préfixes `--hote-distant` sont joignables.
- `syncrust.exe` ne contient aucun serveur.

---

## 12. Risques

| # | Risque | Effet | Parade |
|---|---|---|---|
| R1 | Avis de sécurité russh et MSRV (§0) | rester en 1.88 = version vulnérable | P1 : MSRV 1.89, russh 0.66.1 ; `cargo deny` en CI |
| R2 | Le moteur générique diverge d'`executer.rs` | comportement différent selon local ou distant ; perte de données | tests de parité (lot B), Fable 5.2 conseillé, relecture du Réflecteur centrée sur §5 |
| R3 | Sémantique des dates (table, `date_approx`) | recopies inutiles ou, pire, modification manquée | règles conservatrices (synchro : conflit), tests dédiés, P4 |
| R4 | Diversité des serveurs FTP : formats LIST, MDTM en heure locale, RNTO écrasant ou non, reprise de session TLS exigée (vsftpd `require_ssl_reuse`), codes 450/550 | échecs chez l'utilisateur, invisibles avec le serveur de test | `decalage_dates_s`, contrôle par relecture, mise de côté systématique en FTP, même `ClientConfig` pour le canal de données ; test réel facultatif (§11.4) |
| R5 | Mode actif : pare-feu Windows (invite à la première écoute) ; NAT | échec ou invite inattendue | passif par défaut ; documentation ; P6 (plage de ports) |
| R6 | Débit SFTP limité par la latence | lenteur sur un réseau distant | lecture et écriture en pipeline (16 × 32 Kio), seuil de débit en CI |
| R7 | tokio dans un contexte synchrone : un appel depuis un runtime existant (future interface Tauri v0.6) panique | plantage | runtime propre par connexion ; documenter pour la v0.6 : appeler le moteur dans `spawn_blocking` |
| R8 | rustls ≥ 0.23.48 : `ring::default_provider` obsolète ; un jour, ring retiré au profit d'aws-lc-rs | casse clippy ; dépendance C plus lourde à terme | fournisseur construit explicitement (ou `#[allow(deprecated)]` justifié dans `tls.rs`) ; surveiller rustls 0.24 |
| R9 | `ring` contient du C et de l'assembleur | « pas de C » non strictement tenu | aucune bibliothèque système, compilation par `cc`/MSVC, déjà présent sur le runner ; l'alternative pur Rust (rustls-rustcrypto) n'est pas mûre |
| R10 | Taille (+3 à 5 Mo) et temps de compilation | exe plus gros, CI plus lente | mesure en CI ; fonctions russh au plus juste (pas de DH obsolète ni de 3DES) |
| R11 | Copies de secrets dans les bibliothèques (non effacées) | trace en mémoire | limite documentée, comme en v0.3 |
| R12 | TOFU : premier contact avec un intermédiaire malveillant | identifiants exposés | `cle_hote` imposée recommandée en doc, `syncrust hote verifier`, `premier_contact = refuser` |
| R13 | Serveur qui résout les liens sans le dire (MLSD), ou chemins très longs à télécharger | écriture inattendue dans une cible, échec de chemin | documenté ; côté local, chemins longs gérés par std et `win.rs` |
| R14 | Écriture du serveur FTP maison | travail et bugs propres au serveur de test | périmètre minimal, testé par les clients ; il n'est jamais livré dans `syncrust.exe` |

---

## 13. Points ouverts (à trancher par l'Orchestrateur ou l'utilisateur)

1. **P1. MSRV 1.89.**
   - *Recommandation* : passer à 1.89 pour utiliser russh 0.66.1 (correctifs 2026, dont des DoS côté client et l'ordre `kex_done`).
   - L'autre option est de rester en 1.88 avec russh 0.63.1 : vulnérable connu, `cargo audit` rouge.
2. **P2. Noms des protocoles.**
   - *Recommandation* : `ftps://` = TLS implicite et `ftpes://` = TLS explicite (convention FileZilla, la plus connue sous Windows).
   - Avec la convention de curl, `ftps://` est implicite et il n'existe pas de protocole pour l'explicite.
3. **P3. Premier contact SFTP en simulation et en plan.**
   - *Recommandation* : accepté pour l'exécution, non mémorisé, avec un avertissement (§6.1).
   - L'autre option est de refuser tant qu'aucune exécution réelle ni `syncrust hote verifier` n'a eu lieu.
4. **P4. Fichiers déjà présents sur un serveur qui ne garde pas les dates (premier contact).**
   - *Recommandation* : tailles égales = identique présumé, puis table des dates ; tailles différentes = copie depuis la source en sauvegarde et miroir, conflit en synchro.
   - L'autre option est de toujours recopier en sauvegarde et miroir : plus sûr, mais un premier passage complet.
5. **P5. Coût réseau de `copie.verifier` et de `methode_lente` à distance** (un téléchargement par fichier).
   - *Recommandation* : l'accepter et le documenter. Les commandes de hachage des serveurs (`HASH`, `XSHA256`, `check-file`) sont reportées.
6. **P6. Plage de ports en mode actif.** suppaftp ne choisit pas le port d'écoute : le système le choisit.
   - *Recommandation* : reporter (`port_actif` absent en v0.4).
   - Les autres options : proposer un correctif à suppaftp, ou écrire la séquence PORT/EPRT nous-mêmes via `custom_data_command` (environ 150 lignes, lot C).
7. **P7. FTP en clair.**
   - *Recommandation* : permis, avec une ligne d'information au journal.
   - L'autre option est d'exiger `autoriser_ftp_clair = true` dans la section, ce qui le rendrait plus visible.
8. **P8. Réglages de la reprise inter-exécutions.** Seuil de 8 Mio, recouvrement contrôlé sur 1 Mio, entrées purgées après 30 jours. À confirmer.
9. **P9. Hôtes réels en recette MCP** (`--hote-distant`). Facultatif, aucun par défaut. À activer seulement si l'utilisateur veut recetter son NAS par MCP.
10. **P10. Transferts parallèles.** Reportés (une connexion par côté en v0.4).
11. **P11. Liens SFTP.** Toujours ignorés en v0.4 (ni `suivre` ni `copier_lien` à distance).
12. **P12. Lecture seule distante** (permissions SFTP). Ignorée en v0.4 : `ne_pas_ecraser_lecture_seule` et `ne_pas_supprimer_lecture_seule` ne s'appliquent qu'aux côtés locaux. À documenter.
13. **P13. ZIP vers un serveur distant** (compression + distant). Refusé en v0.4.

---

## 14. Observations

- **À reporter dans AGENTS.md si P1 est accepté** : MSRV 1.89 (§5 et rappel du projet). Workspace à 5 crates (`syncrust-distant`, `syncrust-serveurs-test`).
- **À reporter dans le README (lot F)** : options du serveur MCP `--serveurs-test` et `--hote-distant`, nouveaux outils, sous-commande `syncrust hote`, section « Emplacements distants ».
- **Pour la mémoire de l'Orchestrateur** (constaté dans cette session, pas dit par l'utilisateur) :
  - le conteneur ne peut pas installer d'autre toolchain que la stable (proxy) ;
  - pyftpdlib est installable par pip et sert à des essais FTP jetables ;
  - les essais `/tmp/essai_v04` et `/tmp/ws_v04` peuvent être supprimés.

## 15. Décisions de l'Orchestrateur et de l'utilisateur (11/12/2026)

Ces décisions priment sur les sections précédentes en cas d'écart.

- **P1 — MSRV 1.89** (décision utilisateur) : la MSRV passe de 1.88 à 1.89 pour utiliser russh =0.66.1 et ses correctifs de sécurité de 2026. Le lot 0 met à jour `rust-version` (Cargo.toml), la tâche MSRV de la CI (`rustup toolchain install 1.89`, `cargo +1.89 check`), AGENTS.md et README.
- **P2** : `ftps://` = TLS implicite, `ftpes://` = TLS explicite (convention FileZilla), documentée dans le README.
- **P3** : premier contact SFTP en simulation ou pour un plan : clé acceptée sans être mémorisée, avec une ligne d'information au journal. Une clé différente de celle mémorisée ou épinglée est refusée dans tous les cas.
- **P4 — tailles égales = identiques** (décision utilisateur) : premier passage sur un serveur qui ne garde pas les dates, fichier présent des deux côtés avec la même taille : considéré identique (pas de recopie) ; la table locale des dates prend ensuite le relais.
- **P5** : `copie.verifier` et `methode_lente` restent disponibles à distance ; le journal indique qu'ils coûtent un téléchargement par fichier. En SFTP, `copie.verifier` relit le fichier (pas de raccourci « protocole déjà vérifié »).
- **P6** : plage de ports du mode actif reportée (limite de suppaftp), documentée comme limite connue.
- **P7** : FTP en clair permis, avec une ligne d'information au journal (« identifiants envoyés en clair »). FTPS : jamais de repli en clair si la négociation TLS échoue.
- **P8** : seuils de reprise d'une exécution à l'autre : ceux proposés en §5 ; à ajuster après la recette si besoin.
- **P9 à P13** : reportés ou ignorés en v0.4 comme proposé (hôtes réels en recette MCP, transferts parallèles, liens symboliques SFTP, lecture seule distante, ZIP vers un serveur).
- **Ajouts issus de la spécification C (§9.3, §9.4)** :
  - Pose de date FTP : chaîne MFMT, puis `SITE UTIME`, puis MDTM en écriture ; à défaut, repli sur la table locale des dates (jamais de modification de la date du fichier local).
  - Traduction des noms (lot C et lot D) : à la lecture d'un serveur, les caractères interdits sous Windows `: * ? " < > |` et l'espace final sont traduits en `%3A %2A %3F %22 %3C %3E %7C %20`, et `%` en `%25` pour que la traduction soit réversible ; retraduction à l'envoi. Désactivable par profil (`distant.*.traduire_noms`, vrai par défaut). Conflit de casse côté serveur (deux noms identiques sous Windows) : un des deux est ignoré avec un avertissement.
