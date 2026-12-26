# Plan d'architecture SyncRust v0.5 « Planification, veille, journaux et notifications »

## 0. Constats préalables

- **Dépôt** : branche `v0.5`, issue de `main` (v0.4.0 publiée, f780266). Arbre propre. Workspace de 5 crates, 299 paquets dans `Cargo.lock`, MSRV 1.89, `rustls` épinglé à `=0.23.47`.
- **Toolchain du conteneur** : stable 1.97 seulement. La cible `x86_64-pc-windows-msvc` ne peut pas être installée (static.rust-lang.org refusé par le proxy). Le code Windows n'est donc **compilé que par la CI**. La résolution des dépendances pour Windows, elle, se vérifie ici (`cargo tree --target x86_64-pc-windows-msvc`), sans compiler.
- **Essais jetables faits hors dépôt** (copie du workspace dans `/tmp/ws_v05` avec un crate `essai`, supprimée ensuite ; rien n'est versionné) :
  - **Résolution** avec le vrai verrou : `rustls` reste en 0.23.47. Le verrou passe de **299 à 347 paquets**. Aucun paquet résolu n'exige plus que Rust 1.89. Pour Windows : ni `aws-lc`, ni OpenSSL, ni `native-tls`. `windows-sys` 0.61.2 et `windows` 0.62.2 sont partagés avec la v0.3 ; `notify` et `hostname` ne tirent pas d'autre version.
  - **ureq 3.6.0 est incompatible** avec l'épinglage : il exige `rustls ^0.23.48`. **ureq 3.5.0 convient** (vérifié). De plus, la fonction `rustls` d'ureq ≥ 3.6 active `aws-lc-rs`. On prend donc `ureq =3.5.0` en `rustls-no-provider` et on lui donne le fournisseur `ring` explicitement.
  - **notify 9.0.0 exige Rust 1.91** (MSRV dépassée). **notify 8.2.2** (MSRV 1.88) est résolu et suffit.
  - **Webhook réel** : ureq 3.5 (fournisseur ring, vérificateur de la plateforme, `proxy(None)`, aucune redirection) contre un récepteur HTTP minimal en `std::net` sur 127.0.0.1. POST avec corps JSON et GET avec paramètres encodés : **les deux passent** (statut 204 relu).
  - **SMTP réel** : lettre 0.11.26 (`rustls` + `ring` + `rustls-platform-verifier`, sans `native-tls`) contre un serveur SMTP minimal avec STARTTLS (rustls serveur, certificat signé par une AC de test produite par rcgen). Le client fait `CertificateStore::None` puis `add_root_certificate(AC de test)`. Message multipart HTML + pièce jointe ZIP, AUTH PLAIN : **tout passe** (« 250 »).
  - **notify 8.2** : création de fichier détectée (Linux). **roxmltree 0.21** : relecture de l'élément `<Data>` d'un XML de tâche.
  - **API Windows** : les fonctions `Win32_System_TaskScheduler`, `Win32_System_Variant`, `Win32_System_Ole`, `UI_Notifications` et `Data_Xml_Dom` existent dans `windows` 0.62.2. Les sources montrent `ITaskFolder::RegisterTask(path, xml, flags, userid, password, logontype, sddl)`, `TASK_LOGON_S4U`, `TASK_CREATE_OR_UPDATE` et `ToastNotificationManager::CreateToastNotifierWithId`. Les fonctions `windows-sys` utiles (raccourcis, messages, ToolHelp, alimentation) sont acceptées par Cargo.
- **Faits relevés pendant les essais** :
  - ureq lit `HTTPS_PROXY` dans l'environnement par défaut. Il faut `proxy(None)`, sinon un webhook vers 127.0.0.1 partirait vers le mandataire.
  - Le magasin de racines par défaut d'ureq est `WebPki` (racines figées). Il faut demander `RootCerts::PlatformVerifier`.
  - lettre envoie le nom de la machine dans `EHLO` (fonction `hostname`). C'est le comportement normal ; une option permet de le remplacer.
- **Spécifications** : l'outil Projects n'est pas disponible dans cette session. Le plan s'appuie sur le résumé de la spécification de planification transmis par l'Orchestrateur (§16 « Pour SyncRust »), sur les décisions de l'utilisateur du 13/12/2026 (§15), sur le code et sur ARCHITECTURE.md. Le nom du logiciel d'origine n'apparaît nulle part.

---

## 1. Architecture

### 1.1 Principes

1. **Deux couches de déclenchement, aucun service.**
   - **Couche B** : le Planificateur de tâches de Windows lance la CLI (`syncrustw.exe run …`). Une tâche par profil, rangée dans `\SyncRust`.
   - **Couche A** : un résident `syncrust veille`, lancé à la main ou à l'ouverture de session (par une tâche planifiée), surveille les déclencheurs internes : périodique, fichiers, disque ou clé USB, raccourci clavier, programme.
   - Aucun service Windows, aucune écriture dans le registre, avec une seule exception proposée et explicite : l'inscription de l'identifiant des notifications (P1).
2. **Jamais deux exécutions simultanées d'un même profil.** C'est garanti au plus bas niveau : `lancer_avec_options` prend un **verrou nommé par profil** (mutex `Global\…`) avant toute action. CLI, tâche, veille et MCP passent tous par là.
3. **Le moteur reste sans réseau.** Les notifications (webhooks, e-mail) vivent dans un nouveau crate `syncrust-notif`, injecté dans le moteur par un trait (`Notificateur`), comme `FabriqueDistant` en v0.4. Le cœur appelle le notificateur à la fin de l'exécution, ce qui permet d'écrire le résultat des notifications dans le journal.
4. **Tout ce qui décide est pur et testé sous Linux.**
   - Purs : génération et relecture du XML des tâches, calendrier des occurrences, exécutions manquées, moteur de la veille (horloge, sources et exécutant injectés), filtres de périphériques, analyse des raccourcis, décision de notifier, gabarits, rendu du journal, rotation.
   - Seuls les adaptateurs Windows (COM du Planificateur, fenêtre cachée, mutex, toasts) ne sont prouvés que par la CI Windows et la recette.
5. **Lot 0 unique pour le schéma.** Comme en v0.3 et v0.4, le lot 0 fige les types partagés (profil, configuration globale, journal, `OptionsLancement`, `Rapport`, traits). Les lots suivants n'y touchent plus.
6. **Compatibilité.** Un profil v0.1 à v0.4 se lit, se réécrit et s'exécute à l'identique. Seul le format de journal par défaut change, par décision de l'utilisateur : JSON Lines + HTML. Le journal texte reste disponible en option, et `syncrust_lire_journal` renvoie toujours du texte par défaut.

### 1.2 Crates

| Crate | Rôle | Nouveau |
|---|---|---|
| `syncrust-core` | journal structuré (événements, JSONL, rendus texte et HTML, rotation, lecture) ; verrou de profil ; historique des exécutions ; configuration globale ; schéma des nouvelles sections du profil ; échéance et annulation ; trait `Notificateur` | modifié |
| `syncrust-planif` | Planificateur de tâches (XML pur, relecture, diagnostic, COM `ITaskService`, faux planificateur en mémoire) ; calendrier et exécutions manquées ; moteur de la veille et ses sources Windows (fenêtre cachée : raccourcis, périphériques, alimentation ; sondage des processus ; inactivité ; `notify`) | **oui** |
| `syncrust-notif` | décision (quand notifier), gabarits et variables, webhooks (ureq), e-mail (lettre + ZIP du journal), toasts WinRT ; implémente `Notificateur` | **oui** |
| `syncrust-serveurs-test` | ajout de récepteurs **HTTP** et **SMTP** (STARTTLS et TLS implicite, AUTH PLAIN/LOGIN) sur 127.0.0.1, avec pannes injectables et AC de test | modifié |
| `syncrust-cli` | devient **bibliothèque + deux binaires** : `syncrust.exe` (console) et `syncrustw.exe` (sous-système Windows, sans console, pour les tâches et la veille, voir P2) ; sous-commandes `planifier`, `deplanifier`, `taches`, `veille`, `journal`, `notifications` | modifié |
| `syncrust-mcp` | outils du journal, du verrou, du Planificateur (option `--autoriser-planificateur`, dossier `\SyncRust\Tests` seulement), de la veille (événements injectés, horloge simulée), des notifications ; mode « exécution unique » `--executer` pour les tâches de recette | modifié |

Contrôles de CI ajoutés :
- `syncrust-core` ne dépend ni de `ureq`, ni de `lettre`, ni de `notify`, ni de `roxmltree` : `cargo tree -p syncrust-core -e normal`.
- `syncrust-cli` ne dépend toujours pas de `syncrust-serveurs-test` ni de `rcgen`.

### 1.3 Modules

| Module | Rôle | Lot |
|---|---|---|
| `core/src/profil.rs` + `core/src/profil_v05.rs` | types `Planification`, `Declencheur`, `Notifications`, `OptionsJournal`, champ `id` ; `verifier_coherence` v0.5 ; `inserer_id` (insertion textuelle, commentaires préservés) | 0 |
| `core/src/config_globale.rs` | `data\syncrust.toml` : `[veille]`, `[smtp.<nom>]`, `[notifications]`, `[planificateur]` ; lecture, défauts, chemin MCP `<racine>\data` | 0 |
| `core/src/journal/mod.rs` | `Journal` : API inchangée (`info`, `avertissement`, `erreur`, `detail`, `lignes`, `contenu`) ; événements structurés ; écriture JSONL **au fil de l'eau** ; noms uniques | 0 |
| `core/src/journal/schema.rs` | types sérialisables de la version 1 du schéma (`Evenement`, `Entete`, `Fin`, `Notification`) | 0 |
| `core/src/journal/texte.rs` | rendu texte **identique au format v0.4** (`[AAAA-MM-JJ HH:MM:SS] AVERTISSEMENT : …`) | 0 |
| `core/src/journal/html.rs` | page HTML autonome (CSS en ligne, sans script ni ressource externe) | A |
| `core/src/journal/rotation.rs` | rotation : N journaux, D jours distincts ; motif de nom exact | A |
| `core/src/journal/lecture.rs` | lecture d'un `.jsonl` (tolère une fin manquante), conversion en texte, HTML ou résumé ; lecture d'un ancien `.log` | A |
| `core/src/exclusion.rs` | `VerrouProfil` : mutex nommé `Global\SyncRust.Profil.<empreinte>` (Windows), `File::try_lock` hors Windows (tests) ; `est_occupe` | 0 |
| `core/src/historique.rs` | `data\planif\historique\<id>.jsonl` : début, fin, code, déclencheur, simulation ; ajout atomique par ligne | 0 |
| `core/src/moteur.rs` | verrou, déclencheur et échéance dans `lancer_avec_options` ; appel du `Notificateur` ; historique ; rotation | 0 (accroches), A (rotation) |
| `core/src/executer.rs`, `core/src/distant/executer.rs`, `core/src/scan.rs` | contrôle de l'échéance et de l'annulation **entre deux actions** et entre deux dossiers du scan | B |
| `planif/src/tache/xml.rs` | génération du XML de tâche (schéma 1.3) : déclencheurs, principal, réglages, action, `<Data>` | C |
| `planif/src/tache/lecture.rs` | relecture du XML (roxmltree), `diagnostiquer` (ok, orpheline, modifiée, à mettre à jour, chemin obsolète, désactivée) | C |
| `planif/src/tache/com.rs` | `PlanificateurWindows` : `ITaskService`, dossier, `RegisterTask`, liste, suppression, `Run`, activation | C |
| `planif/src/tache/memoire.rs` | `PlanificateurMemoire` (tests Linux, CI, MCP hors Windows) | 0 |
| `planif/src/calendrier.rs` | occurrences d'une `Planification` entre deux instants (heure locale, changements d'heure) | C |
| `planif/src/manquees.rs` | exécutions manquées : occurrences sans exécution réelle commencée dans le délai de grâce (12 min) | C |
| `planif/src/veille/moteur.rs` | machine à états pure : `traiter(Evenement) -> Vec<Decision>`, prochaine échéance, file d'attente, coalescence | F |
| `planif/src/veille/filtres.rs` | jokers sans casse (lettre, étiquette, numéro de série, nom de programme), analyse de `Ctrl+Alt+S`, fenêtres horaires | F |
| `planif/src/veille/sources_win.rs` | fenêtre cachée de premier niveau : `RegisterHotKey`, `WM_DEVICECHANGE`, `WM_POWERBROADCAST` ; `GetVolumeInformationW` | F |
| `planif/src/veille/processus.rs`, `inactivite.rs`, `fichiers.rs` | sondage ToolHelp (~3 s), `GetLastInputInfo`, surveillance `notify` avec délai de calme | F |
| `planif/src/veille/executant.rs` | `ExecutantProcessus` : lance `syncrustw.exe run … --declencheur …`, attend, relève le code | F |
| `notif/src/decision.rs`, `gabarit.rs` | quand notifier ; variables `%NOM%` ; échappements URL, HTML, JSON | D |
| `notif/src/webhook.rs`, `email.rs`, `toast.rs` | canaux | D |
| `serveurs-test/src/{http,smtp,ac}.rs` | récepteurs et AC de test | E |
| `cli/src/{lib,planifier,taches,veille,journal,notifications}.rs`, `cli/src/bin/syncrustw.rs` | commandes | 0 (squelettes), A, C, D, F, G |
| `mcp/src/outils_{journal,exclusion,planificateur,veille,notifications}.rs` | outils MCP | 0 (vides), A, B, C, D, E, F |

### 1.4 Enchaînement v0.5 (`moteur::lancer_avec_options`)

Les étapes v0.4 sont inchangées. Les ajouts sont **en gras**.

```
 1. journal « Début » : JSONL ouvert sous un nom unique (création exclusive), en-tête
    {profil, id, mode, simulation, déclencheur, version}
 2. **verrou du profil** (VerrouProfil::prendre) : occupé ⇒ abandon « une exécution de ce
    profil est déjà en cours », code 3, journal écrit, AUCUNE autre étape ; abandonné par
    un processus mort ⇒ pris, avertissement au journal ; **historique : début**
 3. variables, cohérence, autorisations, élévation, programme « avant », réseau, VSS…
 4. scan → plan → garde-fous → exécution : **l'échéance (duree_max) et l'annulation sont
    contrôlées entre deux dossiers du scan et entre deux actions** ⇒ abandon « durée
    maximale dépassée (N min) » ou « exécution annulée », code 3, état non enregistré
 5. état, %AUTOINC%, libération, programme « après », déconnexions (inchangés)
 6. journal « Fin » + événement `fin` {résultat, code, durée, rapport}
 7. **notifications** (Notificateur injecté) : chaque canal ajoute un événement
    `notification` au JSONL (réussi ou échec, jamais bloquant, code de retour inchangé)
 8. **rendus** : HTML (par défaut) et texte (option) produits depuis les événements
 9. **rotation** des journaux du profil (jamais celui de l'exécution en cours)
10. **historique : fin** ; libération du verrou (Drop, aussi en cas de panique)
```

- `calculer_plan` ne prend pas le verrou (lecture seule) et n'écrit pas l'historique.
- Une exécution qui échoue avant le scan suit la même fin : « Fin (échec) », notifications, rendus, rotation, historique.

### 1.5 Ce qui est stocké où (portable)

| Fichier | Rôle |
|---|---|
| `data\syncrust.toml` | configuration globale, facultative (MCP : `<racine>\data\syncrust.toml`) |
| `data\planif\historique\<id>.jsonl` | historique des exécutions d'un profil identifié (exécutions manquées, `syncrust taches`) |
| `data\veille\etat.json` | état de la veille, réécrit atomiquement à chaque changement (lu par `syncrust veille etat`) |
| `data\veille\journaux\veille_AAAAMMJJ-HHMMSS.jsonl` | journal de la veille (chargement, déclenchements, refus, exécutions manquées), avec rotation |
| `data\journaux\lancement_*.jsonl` | erreur de `syncrustw.exe` survenue **avant** le journal du profil (profil illisible…), car ce binaire n'a pas de console |
| `<dossier du profil>\journaux\<base>_AAAAMMJJ-HHMMSS.{jsonl,html,log}` | journaux du profil (dossier inchangé ; `[journal] dossier` peut le changer) |

Le Planificateur de tâches stocke les tâches dans le dossier système, ce qui sort par nature de `data\` : c'est le but de la couche B. La tâche porte le chemin **absolu** de l'exécutable. Si la clé USB change de lettre, `syncrust taches` signale « chemin obsolète » et `syncrust taches reparer` réenregistre les tâches.

---

## 2. Dépendances

### 2.1 Choix et versions exactes (vérifiées par résolution et par l'essai du §0)

| Crate | Version | Licence | MSRV | Utilisé par | Justification |
|---|---|---|---|---|---|
| `notify` | `8.2` (8.2.2 résolue), `default-features = false` | CC0-1.0 | 1.88 | planif | `ReadDirectoryChangesW` sous Windows (inotify sous Linux pour les tests). 9.0 exige 1.91. Le délai de calme est écrit à la main (pas de `notify-debouncer-*`) : la règle « remis à zéro à chaque événement » et la suspension pendant l'exécution du profil sont propres à SyncRust. |
| `lettre` | `0.11.26`, `default-features = false`, `features = ["builder", "smtp-transport", "rustls", "ring", "rustls-platform-verifier", "hostname"]` | MIT | 1.85 | notif | SMTP **synchrone** (aucun tokio), STARTTLS et TLS implicite, AUTH PLAIN et LOGIN, multipart et pièces jointes. Racines de Windows par `rustls-platform-verifier` (déjà présent, 0.7.1), AC supplémentaire possible (`add_root_certificate`). `native-tls` (défaut) désactivé. |
| `ureq` | `=3.5.0`, `default-features = false`, `features = ["rustls-no-provider", "platform-verifier"]` | MIT OR Apache-2.0 | 1.85 | notif | Client HTTP synchrone minimal. 3.6 exige `rustls ≥ 0.23.48`, incompatible avec l'épinglage (§0), et sa fonction `rustls` active aws-lc-rs. Fournisseur `ring` passé par `unversioned_rustls_crypto_provider`. À désépingler **avec** `rustls` (R15). |
| `roxmltree` | `0.21` (0.21.3) | MIT OR Apache-2.0 | 1.60 | planif | Relecture du XML renvoyé par le Planificateur (`IRegisteredTask::Xml`) pour le diagnostic. Lecture seule, sans dépendance. La génération est écrite à la main (gabarit + échappement). |
| `windows` | `0.62` (existant) + fonctions `Win32_System_TaskScheduler`, `Win32_System_Variant`, `Win32_System_Ole` (planif) ; `UI_Notifications`, `Data_Xml_Dom` (notif) | MIT OR Apache-2.0 | — | planif, notif | COM `ITaskService` et WinRT des toasts, sans crate intermédiaire. |
| `windows-sys` | `0.61` (existant) + `Win32_UI_Input_KeyboardAndMouse`, `Win32_UI_WindowsAndMessaging`, `Win32_System_Diagnostics_ToolHelp`, `Win32_System_Power`, `Win32_System_RemoteDesktop` (session), `Win32_Storage_FileSystem`, `Win32_System_Threading` | MIT OR Apache-2.0 | — | core (mutex), planif | `CreateMutexW`, `RegisterHotKey`, `RegisterDeviceNotificationW`, `CreateToolhelp32Snapshot`, `GetLastInputInfo`, `ProcessIdToSessionId`. |
| `rustls` | `=0.23.47` (existant) | — | — | notif (via lettre et ureq) | Épinglage conservé (voir ARCHITECTURE v0.4). |
| `zip`, `sha2`, `chrono`, `serde_json`, `getrandom`, `zeroize`, `rpassword` | existants | — | — | core, notif, planif, cli | ZIP du journal ; empreintes (noms de mutex, `<Data>`) ; calendrier ; JSONL ; identifiant de profil ; secrets ; saisie du mot de passe Windows. |
| `rcgen` | existant | — | — | serveurs-test | AC de test + certificat SMTP signé. |

**Écartés** :
- `reqwest` : tokio, hyper ; trop lourd pour quelques requêtes.
- `ureq ≥ 3.6` : rustls ≥ 0.23.48, voir ci-dessus.
- `tauri-winrt-notification` / `winrt-notification` : une couche et une version de `windows` de plus pour 80 lignes.
- `windows-service` : aucun service, par décision.
- Moteurs de gabarits (`tera`, `handlebars`, `minijinja`) : les besoins se limitent à `%NOM%` et à trois échappements ; le HTML du journal est écrit à la main.
- `uuid` : l'identifiant est 16 octets de `getrandom` mis en forme à la main.
- WMI (`wmi`) : pour les processus, un sondage ToolHelp toutes les 3 s suffit ; pour les volumes, `WM_DEVICECHANGE` suffit. WMI ajouterait du COM asynchrone et des droits variables.
- Repli `schtasks.exe` + XML : le mot de passe du mode « connecté ou non » passerait sur la ligne de commande (`/RP`), visible dans la liste des processus. On utilise COM seulement. `schtasks /Query /XML` ne sert qu'aux contre-vérifications de la CI.

### 2.2 Impact

- **Cargo.lock** : +48 paquets (299 → 347 mesuré), dont `url` et `idna` (tirés par lettre ; la v0.4 les avait évités, ils restent hors du cœur). Écrit **une seule fois par le lot 0**.
- **Licences** : nouvelles licences CC0-1.0 (notify), 0BSD (quoted_printable), Unlicense/MIT (walkdir), toutes compatibles MIT. Si `deny.toml` est ajouté (recommandé depuis la v0.4), les autoriser.
- **Taille** : `syncrust.exe` environ +1 à +1,5 Mo (lettre, ureq, notify, roxmltree ; rustls et ring déjà présents). `syncrustw.exe` : même taille.
- **MSRV** : inchangée (1.89). `File::try_lock` (stable depuis 1.89) est utilisé hors Windows.

---

## 3. Schéma TOML

### 3.1 Profil : nouvelles clés

Toutes facultatives, avec `#[serde(default, skip_serializing_if = "est_defaut")]` : un profil v0.4 relu et réécrit reste identique.

```toml
# Identifiant stable du profil (v0.5). Ajouté par `syncrust planifier` (insertion
# textuelle en tête de fichier : commentaires et mise en forme préservés).
id = "9f1c2b7e-4a3d-4e8b-9c51-0d2f6a7b8c90"

[planification]                 # couche B : une tâche du Planificateur
actif = true                    # false : tâche conservée mais désactivée
type = "hebdomadaire"           # quotidien | hebdomadaire | mensuel | une_fois | ouverture_session
debut = "2026-12-14T21:30"      # date et heure LOCALES (l'heure suit les changements d'heure)
fin = ""                        # date d'expiration facultative
tous_les = 1                    # quotidien : tous les N jours ; hebdomadaire : toutes les N semaines
jours = ["lun", "jeu"]          # hebdomadaire ; lun mar mer jeu ven sam dim
jours_du_mois = [1, 15]         # mensuel ; entier 1-31 ou "dernier"
semaine_du_mois = ""            # mensuel par jour de semaine : premiere | deuxieme | troisieme | quatrieme | derniere (+ jours)
mois = []                       # mensuel : vide = tous ; jan fev mar avr mai juin juil aou sep oct nov dec
repeter_toutes_min = 0          # répétition dans la journée (0 = aucune ; min 5)
repeter_pendant_min = 0         # durée de la répétition (0 = jusqu'à la fin de la journée)
delai_ouverture_min = 0         # ouverture_session : délai après la connexion
compte = "connecte"             # connecte | mot_de_passe | sans_mot_de_passe
reveiller = false               # sortir l'ordinateur de la veille
rattrapage = true               # exécuter dès que possible si l'heure a été manquée
secteur_seulement = false       # pas sur batterie ; arrêt si passage sur batterie
duree_max_min = 0               # 0 = illimitée ; contrôlée par SyncRust (+ filet du Planificateur)

[[declencheurs]]                # couche A : surveillés par `syncrust veille`
type = "periodique"
toutes_les_min = 60
fenetre = "08:00-20:00"         # facultatif ; peut passer minuit (22:00-06:00)
jours = ["lun", "mar", "mer", "jeu", "ven"]
inactivite_min = 0              # >0 : seulement si l'utilisateur est inactif depuis N min
au_demarrage = false            # une exécution dès le démarrage de la veille
interactif = false              # voir §5.5
actif = true

[[declencheurs]]
type = "fichiers"
cotes = "gauche"                # gauche | droite | les_deux (côtés LOCAUX ou UNC seulement)
calme_s = 30                    # délai de calme, remis à zéro à chaque événement (min 2)
inactivite_min = 0              # option « temps d'inactivité »

[[declencheurs]]
type = "peripherique"           # insertion d'un disque ou d'une clé USB
lettre = "E:"                   # jokers ? et *, sans casse ; au moins un des trois filtres
etiquette = "SAUVEGARDE*"
numero_serie = "1A2B-3C4D"      # numéro de série du volume, XXXX-XXXX
delai_s = 5                     # attente après l'arrivée (volume prêt)

[[declencheurs]]
type = "raccourci"
touches = "Ctrl+Alt+S"          # Ctrl, Alt, Maj, Win + touche (A-Z, 0-9, F1-F24…)

[[declencheurs]]
type = "programme"
evenement = "arret"             # demarrage | arret
nom = "outlook.exe"             # nom d'image, jokers, sans casse
delai_s = 5

[notifications]                 # valeurs communes aux canaux (chaque canal peut les surcharger)
quand = "toujours"              # toujours | avertissement (code ≥ 1) | echec (code ≥ 2)
pas_en_simulation = true
pas_manuel = false              # aucune notification pour une exécution lancée à la main
signaler_manquees = false       # la veille notifie une exécution planifiée manquée

[notifications.toast]
actif = true
quand = "toujours"

[[notifications.webhook]]
url = "https://ntfy.example.org/sauvegardes?titre=%PROFILENAME%"
url_coffre = ""                 # OU : NOM d'une entrée du coffre dont le mot de passe est l'URL
jeton_coffre = ""               # NOM d'une entrée du coffre ⇒ en-tête Authorization: Bearer
methode = "auto"                # auto (POST si `message`, sinon GET) | get | post
message = '{"profil":"%PROFILENAME%","resultat":"%RUNRESULT%","code":%CODE%}'
type_contenu = "application/json"
quand = "echec"
delai_s = 10
essais = 2                      # 1 = aucun réessai ; au plus 5
pause_s = 5

[notifications.email]
actif = true
quand = "echec"
compte = "principal"            # compte [smtp.principal] de data\syncrust.toml
a = ["moi@example.org"]
objet = "SyncRust : %PROFILENAME% : %RUNRESULT%"
format = "html"                 # html | texte
corps = ""                      # gabarit facultatif ; vide = corps intégré (résumé)
joindre = "zip"                 # aucun | zip (JSONL + HTML) | html
taille_max_jointe_mo = 10

[journal]
html = true                     # rendu HTML autonome (défaut : vrai)
texte = false                   # journal texte v0.4 en plus (défaut : faux)
garder_nombre = 0               # N : au plus N journaux (0 = illimité)
garder_jours = 0                # D : seulement les journaux des D derniers jours distincts (0 = illimité)
dossier = ""                    # vide : `journaux` à côté du profil (comportement v0.4)
```

Le JSONL est toujours écrit : c'est le format natif. HTML et texte sont des rendus.

### 3.2 Fichier global `data\syncrust.toml` (facultatif)

```toml
version = 1

[veille]
profils = ['profils\*.toml']    # motifs relatifs au dossier de l'exécutable (MCP : à la racine)
file_attente = true             # une exécution à la fois, dans l'ordre (sinon : profils différents en parallèle)
journal_garder_nombre = 30

[planificateur]
dossier = '\SyncRust'           # dossier de la bibliothèque des tâches

[notifications]
aumid = "SyncRust.Portable"     # identifiant des toasts (voir P1)

[smtp.principal]
serveur = "smtp.example.org"
port = 587
securite = "starttls"           # starttls | tls (implicite) | aucune
identifiant = "smtp-principal"  # NOM d'une entrée du coffre (utilisateur + mot de passe)
expediteur = "SyncRust <moi@example.org>"
certificat_ac = ''              # AC supplémentaire au format PEM (serveur à certificat privé)
nom_ehlo = ""                   # vide : nom de la machine
delai_s = 30
```

- Absent : valeurs par défaut. Pas de `[smtp.*]` : un profil avec `[notifications.email]` est refusé au chargement de la configuration de notification, avec un message clair.
- Le fichier est lu par la CLI, la veille et le MCP. Le cœur le reçoit déjà chargé (`OptionsLancement::config`).

### 3.3 `Profil::verifier_coherence` : règles v0.5

Refus, avec un message clair :
- `[[declencheurs]] type = "fichiers"` sur un côté distant (`ftp://`, `sftp://`…) : « surveillance des fichiers impossible sur un emplacement distant » ;
- `cotes = "droite"` ou `"les_deux"` avec une destination ZIP (`compression` ≠ `aucune`) ;
- un `peripherique` sans aucun filtre ; un `raccourci` illisible, sans modificateur, ou utilisé deux fois dans le même profil ;
- `toutes_les_min` < 1, `calme_s` < 2, `repeter_toutes_min` entre 1 et 4, `essais` hors 1 à 5 ;
- une fenêtre horaire illisible ; un jour inconnu ; `jours_du_mois` hors 1-31 / `dernier` ;
- `hebdomadaire` sans `jours` ; `mensuel` sans `jours_du_mois` ni `semaine_du_mois` ; `une_fois` dans le passé, refusé seulement par `planifier` et pas au chargement ;
- `compte = "mot_de_passe"` ou `"sans_mot_de_passe"` avec `[notifications.toast]` actif : avertissement seulement, car le toast ne s'affiche pas hors de la session ouverte ;
- `webhook` sans `url` ni `url_coffre`, ou avec les deux ; schéma autre que `http`/`https` ; identifiants dans l'URL (`user@`) ;
- `email` sans destinataire ;
- `[journal] dossier` vide de sens (caractères interdits).

Règles de la configuration globale (`ConfigGlobale::verifier`) :
- `securite = "aucune"` avec `identifiant` : refus, le mot de passe partirait en clair (P10) ;
- `port` 0 ; `certificat_ac` illisible ;
- deux profils de `[veille] profils` avec le même `id`, ou le même raccourci : refus au chargement de la veille.

### 3.4 Compatibilité

- Profil v0.1 à v0.4 : aucune des nouvelles sections. Il est lu, réécrit et exécuté à l'identique (aller-retour TOML ; suite v0.4 inchangée).
- L'`id` n'est **jamais** ajouté sans une commande explicite (`planifier`, `veille` ne l'ajoute pas). Insertion textuelle en tête (après un éventuel BOM), jamais par `Profil::sauver`, qui perdrait les commentaires. Un profil sans `id` ne peut pas être planifié avant cette insertion, faite par `planifier` après confirmation (`--oui` en non interactif). La veille le surveille sous une clé dérivée de son chemin.
- Un profil v0.5 lu par une v0.4 : sections inconnues signalées (mécanisme existant), comportement v0.4.
- Journaux : les anciens `.log` restent lisibles (`syncrust journal`, `syncrust_lire_journal`) et comptent dans la rotation (même motif de nom).

---

## 4. Journal (décision 4)

### 4.1 Schéma JSON Lines, version 1

Une ligne = un objet JSON, UTF-8, `\n`. Le champ `v` est sur **chaque** ligne, pour qu'une ligne isolée reste interprétable. Les dates sont en RFC 3339 locales, avec décalage et millisecondes.

```json
{"v":1,"type":"debut","t":"2026-12-14T21:30:00.120+01:00","profil":"Photos","id":"9f1c…","mode":"miroir","simulation":false,"declencheur":{"type":"planificateur"},"version":"0.5.0"}
{"v":1,"type":"ligne","t":"…","niveau":"info","msg":"Mode : miroir"}
{"v":1,"type":"ligne","t":"…","niveau":"avertissement","msg":"…"}
{"v":1,"type":"ligne","t":"…","niveau":"detail","msg":"Copie G->D Sous\\a.txt"}
{"v":1,"type":"fin","t":"…","resultat":"avertissements","code":1,"duree_ms":8123,"rapport":{…Rapport sérialisé…}}
{"v":1,"type":"notification","t":"…","canal":"email","reussi":true,"msg":"envoyé à 1 destinataire"}
```

- `niveau` : `info`, `avertissement`, `erreur`, `detail` (les quatre méthodes existantes de `Journal`).
- `resultat` : `reussite` (0), `avertissements` (1), `echec` (2), `abandon` (3).
- `declencheur.type` : `manuel`, `planificateur`, `periodique`, `fichiers`, `peripherique`, `raccourci`, `programme`, `ouverture_session`, `mcp`, plus des détails facultatifs (lettre, programme…).
- Un lecteur **ignore** les champs et les types qu'il ne connaît pas. Un fichier sans `fin` est « incomplet » (processus tué).
- Le schéma v1 est figé par le lot 0 ; toute évolution incompatible passe à `v = 2`.
- Écriture **au fil de l'eau** : ligne écrite à chaque événement (tampon vidé à chaque avertissement ou erreur, et au plus toutes les secondes sinon). Un journal existe donc même si le processus est tué.
- Le contenu suit les règles v0.3/v0.4 : aucun secret, aucune URL avec identifiants, filtres développés non reproduits dans les erreurs.

### 4.2 Rendu texte

`journal/texte.rs` reproduit **exactement** le format v0.4 (`[AAAA-MM-JJ HH:MM:SS] ` + préfixe de niveau + message). `Journal::contenu()` et `Journal::lignes()` gardent leur sortie : les tests existants qui comparent des lignes restent valides. Le fichier `.log` n'est écrit que si `[journal] texte = true`.

### 4.3 Rendu HTML autonome

- Un fichier `.html` à côté du `.jsonl`, même nom de base, produit à la fin depuis les événements en mémoire.
- `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'">`, CSS en ligne, **aucun script, aucune image externe, aucune police externe**.
- Contenu :
  - en-tête : profil, mode, déclencheur, début, fin, durée, code et résultat en couleur ;
  - tableau des compteurs du rapport ;
  - sections repliables `<details>` pour les erreurs, les conflits, les avertissements et le détail ;
  - notifications.
- Tout texte est échappé (`& < > " '`). Test avec un fichier nommé `<script>alert(1)</script>.txt`.
- Le rendu reste lisible jusqu'à 100 000 lignes de détail. Au-delà, le détail HTML est tronqué avec la mention « détail complet dans le JSONL ».

### 4.4 Noms et rotation

- Nom : `<base>_AAAAMMJJ-HHMMSS.jsonl`, puis `_2`, `_3`… (création exclusive, comme en v0.4). `.html` et `.log` prennent le **même** nom de base.
- `Rapport.journal` désigne désormais le `.jsonl`. Nouveaux champs : `journal_html` et `journal_texte` (`Option<PathBuf>`).
- **Rotation** (`rotation.rs`, après les rendus) :
  - Candidats : fichiers **ordinaires** (pas de lien) du dossier des journaux, non récursif, dont le nom correspond **exactement** à `^<base>_\d{8}-\d{6}(_\d+)?\.(jsonl|html|log)$`. Ils sont regroupés par nom de base : un groupe = une exécution.
  - Âge lu dans le **nom** (horodatage), jamais dans la date du fichier : résultat déterministe et testable.
  - `garder_nombre = N` (> 0) : seuls les N groupes les plus récents sont gardés.
  - `garder_jours = D` (> 0) : seuls les groupes des D derniers **jours distincts** où il y a eu une exécution sont gardés. Une semaine sans exécution ne vide donc pas l'historique.
  - Les deux réglages ensemble : il faut satisfaire les deux, si bien que N l'emporte quand D garderait plus de N groupes (« N prioritaire », P4).
  - Le groupe de l'exécution en cours n'est jamais supprimé. Un échec de suppression donne une ligne d'avertissement au journal de la veille ou dans la sortie, mais pas dans le rapport.
  - Défaut : `0` et `0`, aucune rotation, comme en v0.4 (P4).
- `syncrust journal purger <profil>` applique la rotation à la demande.

### 4.5 Lecture (`lecture.rs`) et `syncrust_lire_journal`

- `lire_journal(chemin) -> JournalLu { entete, lignes, fin, notifications, incomplet }`. Un `.log` v0.4 donne `JournalLu` avec les seules lignes.
- Conversions : `en_texte` (format v0.4), `en_html`, `resume` (en-tête + fin).
- **MCP `syncrust_lire_journal`** (compatibilité) :
  - sur un dossier : liste des `.jsonl` **et** des `.log`, triée ;
  - sur un `.jsonl` : **texte** par défaut ;
  - sur un `.log` ou tout autre fichier : contenu brut, comme avant ;
  - nouveau paramètre `format` : `texte` (défaut), `json` (tableau d'événements), `html`, `resume`.
- **MCP `syncrust_executer`** : le champ `journal` reste le **texte** (rendu du JSONL). Ajout de `journaux: {jsonl, html, texte}` (chemins relatifs).

---

## 5. Déclenchement

### 5.1 Verrou nommé par profil (`exclusion.rs`)

- Clé : `id` du profil s'il existe, sinon chemin canonique du fichier profil en minuscules. Nom du mutex : `Global\SyncRust.Profil.<32 hex de SHA-256(clé)>`. Le chemin n'est jamais exposé aux autres utilisateurs.
- Windows : `CreateMutexW` puis `WaitForSingleObject(…, 0)`.
  - `WAIT_OBJECT_0` : pris.
  - `WAIT_ABANDONED` : pris, avec l'avertissement « l'exécution précédente s'est interrompue sans libérer le profil ».
  - `WAIT_TIMEOUT` : occupé.
  - `ERROR_ACCESS_DENIED` à l'ouverture, quand le mutex appartient à un autre utilisateur : **occupé**.
- `Global\` vaut pour toutes les sessions : une tâche S4U (session 0) et la veille de l'utilisateur se voient. Créer un mutex dans `Global\` n'exige pas `SeCreateGlobalPrivilege`, réservé aux mappages de fichiers (à vérifier en CI, R11).
- Hors Windows (tests) : `File::try_lock` sur `<temp>/syncrust-verrous/<empreinte>.lock`.
- `VerrouProfil::est_occupe(cle)` sert à la veille : elle sonde le verrou avant de lancer, pour ne pas multiplier les journaux d'abandon.
- **Toujours actif**, sans option : « jamais deux exécutions simultanées ».

### 5.2 Couche B : Planificateur de tâches (`syncrust-planif::tache`)

**Emplacement et nom** : `\SyncRust\<nom du profil assaini> (<8 premiers caractères de l'id>)`. Assainissement : `\ / : * ? " < > |` et caractères de contrôle remplacés par `_`, au plus 200 caractères. MCP : `\SyncRust\Tests\…` exclusivement.

**XML** (schéma 1.3, généré par `generer_xml`, pur) :
- `RegistrationInfo` : `Author = SyncRust`, `Description` (profil, mode, résumé du calendrier), `URI`.
- `Triggers` :
  - `quotidien` : `CalendarTrigger/ScheduleByDay(DaysInterval)` ;
  - `hebdomadaire` : `ScheduleByWeek(WeeksInterval, DaysOfWeek)` ;
  - `mensuel` : `ScheduleByMonth(DaysOfMonth avec Last, Months)` ou `ScheduleByMonthDayOfWeek` ;
  - `une_fois` : `TimeTrigger` ;
  - `ouverture_session` : `LogonTrigger(UserId, Delay)` ;
  - `Repetition(Interval, Duration)` si demandée ; `StartBoundary` en heure locale **sans** fuseau (suit les changements d'heure) ; `EndBoundary` si `fin`.
- `Principals/Principal` :
  - `UserId` = SID de l'utilisateur courant ;
  - `LogonType` = `InteractiveToken` (`connecte`), `Password` (`mot_de_passe`) ou `S4U` (`sans_mot_de_passe`) ;
  - `RunLevel` = `HighestAvailable` si `elevation = "toujours"`, sinon `LeastPrivilege`.
- `Settings` :
  - `MultipleInstancesPolicy = IgnoreNew` (toujours) ;
  - `StartWhenAvailable` = `rattrapage` ; `WakeToRun` = `reveiller` ;
  - `DisallowStartIfOnBatteries` et `StopIfGoingOnBatteries` = `secteur_seulement` ;
  - `ExecutionTimeLimit` = `duree_max_min + 15 min` (filet ; `PT0S` si illimitée) ;
  - `Enabled` = `actif` ; `AllowHardTerminate = true`.
- `Actions/Exec` :
  - `Command` = chemin absolu de `syncrustw.exe` ;
  - `Arguments` = `run "<profil absolu>" --declencheur planificateur`, plus `--journaux`/`--donnees` si non standard ; guillemets selon les règles de `CommandLineToArgvW`, et refus d'un chemin contenant `"` ou un saut de ligne ;
  - `WorkingDirectory` = dossier de l'exécutable.
- `Data` : JSON `{"syncrust":1,"id":"…","profil":"<chemin absolu>","exe":"<chemin absolu>","empreinte":"<SHA-256 de la planification normalisée>"}`.
- Toutes les valeurs sont échappées en XML.

**Enregistrement** (`com.rs`) :
- `CoInitializeEx(COINIT_MULTITHREADED)`, `ITaskService::Connect()`.
- Dossier `\SyncRust` créé au besoin. S'il faut des droits administrateur (P3) : relance élevée **une fois**, avec un SDDL qui donne le contrôle à l'utilisateur courant, ou repli à la racine avec le préfixe `SyncRust - `.
- `RegisterTask(chemin, xml, TASK_CREATE_OR_UPDATE, userId, password, logonType, sddl vide)`.
- **Mode `mot_de_passe`** : le mot de passe Windows est saisi par `rpassword` (sans écho), placé dans un `Zeroizing<String>`, puis dans un `VARIANT` BSTR passé directement à `RegisterTask`. Le BSTR est **écrasé puis libéré** juste après. Il n'est jamais stocké, journalisé, passé en argument ni renvoyé. Il n'existe **aucune** option `--mot-de-passe`.
- `syncrust taches reparer` redemande le mot de passe pour ces tâches.

**Relecture et diagnostic** (`lecture.rs`, pur, sur le XML relu par `IRegisteredTask::Xml`) :

| État | Condition |
|---|---|
| `ok` | `<Data>` présent, profil trouvé, même `id`, empreinte égale, déclencheurs, principal, réglages et action égaux à ceux recalculés |
| `orpheline` | profil absent, `id` différent, ou profil sans `[planification]` |
| `a_mettre_a_jour` | `[planification]` du profil changée depuis l'enregistrement (empreinte) |
| `modifiee` | tâche changée hors SyncRust (heure, compte, action…) : champs cités |
| `chemin_obsolete` | `exe` ou `profil` de l'action introuvable (clé USB déplacée) |
| `desactivee` | `Enabled = false` alors que `actif = true` (ou l'inverse) |
| `etrangere` | tâche du dossier sans `<Data>` SyncRust : affichée, **jamais modifiée ni supprimée** |

La comparaison porte sur des champs normalisés (durées ISO 8601, dates sans secondes, booléens par défaut du schéma), jamais sur le texte XML brut que le Planificateur reformate.

**Trait** (le faux en mémoire sert aux tests Linux et à la CI de la logique) :
```rust
pub trait Planificateur {
    fn lister(&self, dossier: &str) -> Result<Vec<TacheLue>>;
    fn enregistrer(&self, chemin: &str, xml: &str, compte: &CompteTache) -> Result<TacheLue>;
    fn supprimer(&self, chemin: &str) -> Result<()>;
    fn executer(&self, chemin: &str) -> Result<()>;
    fn activer(&self, chemin: &str, actif: bool) -> Result<()>;
    fn supprimer_dossier_si_vide(&self, dossier: &str) -> Result<()>;
}
pub enum CompteTache { Connecte, MotDePasse { mot_de_passe: Secret }, SansMotDePasse }
pub struct TacheLue { pub chemin: String, pub xml: String, pub etat: EtatTache,
    pub derniere_execution: Option<DateTime<Local>>, pub prochaine_execution: Option<DateTime<Local>>,
    pub dernier_resultat: Option<i32>, pub donnees: Option<DonneesSyncRust> }
```

### 5.3 Exécutions manquées (`calendrier.rs`, `manquees.rs`)

- `occurrences(planif, depuis, jusqu_a) -> Vec<DateTime<Local>>` : pure.
  - Heure locale inexistante (passage à l'heure d'été) : décalée de +1 h.
  - Heure ambiguë (retour à l'heure d'hiver) : première occurrence seulement.
  - Ces règles sont comparées à `NextRunTime` du Planificateur en CI (R7).
- Une occurrence `t` est **manquée** si :
  - `t + 12 min < maintenant` ;
  - `t` est postérieure à l'enregistrement de la tâche et à la dernière vérification ;
  - aucune exécution **réelle** (pas en simulation) n'a commencé dans `[t − 1 min, t + 12 min]` (historique `data\planif\historique\<id>.jsonl`).
- **Rattrapage** : il est fait par Windows (`StartWhenAvailable`). SyncRust **signale** les exécutions manquées (P11) :
  - `syncrust taches` ;
  - journal de la veille, vérifié au démarrage de la veille, à la sortie de veille de l'ordinateur et toutes les 10 min ;
  - notification si `signaler_manquees = true`.
- Déclencheur périodique interne après une veille de l'ordinateur : **au plus une** exécution de rattrapage, jamais N.

### 5.4 Couche A : `syncrust veille`

**Processus** : `syncrustw.exe veille` (ou `syncrust.exe veille` dans une console).
- Une seule veille par dossier de données et par session : mutex `Local\SyncRust.Veille.<empreinte du dossier data>`.
- Arrêt par l'événement nommé `Local\SyncRust.Veille.Arret.<empreinte>` (`syncrust veille arreter`).
- État dans `data\veille\etat.json` (`syncrust veille etat`).

**Moteur pur** (`veille/moteur.rs`) :
```rust
pub trait Horloge: Send + Sync { fn maintenant(&self) -> DateTime<Local>; }
pub trait Executant: Send + Sync {
    fn lancer(&self, d: &Demande) -> Result<Lancement>;   // non bloquant
    fn est_occupe(&self, cle: &CleProfil) -> bool;
}
pub enum Evenement {
    Tic,                                                     // échéance atteinte
    Fichier { profil: CleProfil, cote: Cote },
    Volume { lettre: char, etiquette: String, numero_serie: String, pret: bool },
    Raccourci { id: u32 },
    Processus { nom: String, pid: u32, demarre: bool },
    Inactivite { secondes: u64 },
    Reprise,                                                 // sortie de veille de l'ordinateur
    FinExecution { profil: CleProfil, code: i32 },
    SurveillanceRetablie { /* … */ volume_inconnu: bool }, VolumeInattendu { /* … */ }, // §B1 de la relecture : `veille/volumes.rs`
    Recharger, Arret,
}
pub enum Decision { Lancer(Demande), MettreEnFile(Demande), Ignorer { profil: CleProfil, raison: String } }
impl MoteurVeille {
    pub fn nouveau(config: &ConfigVeille, profils: Vec<ProfilSurveille>, horloge: Arc<dyn Horloge>) -> Result<Self>;
    pub fn traiter(&mut self, e: Evenement) -> Vec<Decision>;
    pub fn prochaine_echeance(&self) -> Option<DateTime<Local>>;
    pub fn etat(&self) -> EtatVeille;
}
```

**Règles des déclencheurs** :

| Déclencheur | Règle |
|---|---|
| `periodique` | échéance = dernière exécution + N min, alignée sur la fenêtre et les jours ; hors fenêtre : prochaine ouverture de la fenêtre ; `inactivite_min` : l'échéance attend que l'inactivité (sondée toutes les 10 s par `GetLastInputInfo`) atteigne N min ; `Reprise` : au plus une exécution de rattrapage |
| `fichiers` | `notify` récursif sur la racine locale de chaque côté surveillé ; chaque événement remet le délai de calme à zéro ; événements ignorés pour `*.syncrust.tmp`, `$SRV$`, le dossier des journaux, l'état et les éléments exclus par le filtre du profil ; **pendant l'exécution du profil et 2 s après, les événements du côté écrit par une sauvegarde ou un miroir (droite) sont ignorés ; les autres sont mémorisés et donnent un passage de contrôle après la fin** (décision révisée à la relecture : les ignorer perdait des modifications) ; débordement du tampon : `Rescan` sous Linux, perdu sans signal sous Windows (`notify` 8.2.2) ; `inactivite_min` : comme ci-dessus |
| `peripherique` | `DBT_DEVICEARRIVAL` / `DBT_DEVTYP_VOLUME` (masque des lettres), reçu par une **fenêtre cachée de premier niveau** (une fenêtre `HWND_MESSAGE` ne reçoit pas cette diffusion) ; attente `delai_s`, puis `GetVolumeInformationW` ; filtres en ET, jokers sans casse ; volume illisible (BitLocker verrouillé) : rien, on attend la notification suivante ; **double notification** (BitLocker, ou deux arrivées) : une seule exécution par numéro de série dans une fenêtre de 60 s ; volumes déjà présents au démarrage : ignorés |
| `raccourci` | `RegisterHotKey(fenêtre cachée, id, MOD_* \| MOD_NOREPEAT, vk)` ; échec (déjà pris par un autre programme) : erreur au journal de la veille et toast, déclencheur inactif ; unicité vérifiée au chargement entre profils |
| `programme` | instantané ToolHelp toutes les 3 s ; `demarrage` : nouveau PID dont le nom correspond ; `arret` : plus aucune instance correspondante (le dernier PID a disparu) ; `delai_s` avant de lancer |
| `ouverture_session` | via le Planificateur (§5.6), pas via la veille |

- **File d'attente** (`[veille] file_attente`) :
  - `true` : une exécution à la fois, dans l'ordre d'arrivée, avec au plus une demande en attente par profil (coalescence).
  - `false` : des profils différents en parallèle ; une nouvelle demande pour un profil occupé est ignorée, avec une ligne au journal.
  - Dans les deux cas, le verrou du §5.1 reste la garantie finale.
- **Rechargement** : la veille surveille ses profils et `syncrust.toml` (notify). Un changement provoque `Recharger`, avec une ligne au journal. Un profil devenu invalide est désactivé avec une erreur, sans arrêter la veille.

### 5.5 Mode interactif ou non (par déclencheur)

- **Non interactif** (défaut) : `syncrustw.exe run … --declencheur <type>`, aucune invite. `elevation = "toujours"` dans un processus non élevé donne un échec clair (code 2), comme en v0.3 hors console.
- **Interactif** : toast « début de <profil> » avant le lancement, et invite UAC permise si `elevation = "toujours"` (relance élevée existante). Les toasts de fin restent régis par `[notifications.toast]`.

### 5.6 Ouverture de session

- `syncrust veille installer` crée la tâche `\SyncRust\Veille` :
  - `LogonTrigger` de l'utilisateur courant, `InteractiveToken` ;
  - action `syncrustw.exe veille` ;
  - `ExecutionTimeLimit = PT0S`, `MultipleInstancesPolicy = IgnoreNew`, pas d'arrêt sur batterie ;
  - `<Data>` de type `veille`.
- `syncrust veille desinstaller` la supprime.
- Un profil peut aussi avoir `[planification] type = "ouverture_session"` (avec `delai_ouverture_min`) : c'est une tâche de profil ordinaire.

### 5.7 Durée maximale et annulation

- `OptionsLancement::echeance: Option<Instant>` (calculée depuis `duree_max_min` ou `--duree-max`).
- `OptionsLancement::annulation: Option<Arc<AtomicBool>>` : Ctrl+C dans la CLI, arrêt de la veille, MCP.
- Contrôle **entre deux actions** (exécuteurs disque et distant) et **entre deux dossiers** (scan). Jamais au milieu d'un fichier : une copie en cours se termine (temporaire puis renommage).
- Abandon : code 3, actions restantes non exécutées, état de base **non** enregistré (comme `max_erreurs`).
- Le Planificateur garde un filet (`ExecutionTimeLimit` + 15 min) pour un processus bloqué. Sa terminaison brutale peut laisser un `*.syncrust.tmp`, déjà ignoré par le scan.

### 5.8 Codes de sortie (documentés dans le README)

| Code | Sens |
|---|---|
| 0 | réussite |
| 1 | réussite avec avertissements ou conflits |
| 2 | échec : erreurs de fichiers, erreur avant le scan, profil invalide, erreur de la CLI |
| 3 | abandon : garde-fou, `max_erreurs`, programme « avant », connexion perdue, **durée maximale dépassée**, **exécution annulée**, **profil déjà en cours** |

Ces codes sont inchangés (P6). Le message d'abandon distingue les cas, et le Planificateur affiche le code dans « Résultat de la dernière exécution ».

---

## 6. Notifications (décision 2)

### 6.1 Décision et variables

- `doit_notifier(canal, fin) -> bool` (pur) :
  - `quand` : `toujours` ; `avertissement` si code ≥ 1 ; `echec` si code ≥ 2 ;
  - `pas_en_simulation` ;
  - `pas_manuel` : déclencheur `manuel` ou `mcp` sans déclencheur simulé.
- **Variables** des gabarits (objet, corps, URL, message) :
  - internes v0.2 : dates, `PROFILENAME`… ;
  - nouvelles : `%RUNRESULT%` (`Réussite`, `Avertissements`, `Échec`, `Abandon`), `%PROFILEFAILED%`, `%CODE%`, `%MODE%`, `%DECLENCHEUR%`, `%SIMULATION%`, `%DEBUT%`, `%FIN%`, `%DUREE%`, `%COPIES%`, `%SUPPRESSIONS%`, `%OCTETS%`, `%ERREURS%`, `%AVERTISSEMENTS%`, `%CONFLITS%`, `%JOURNAL%` (nom du fichier seulement, jamais le chemin), `%ABANDON%`.
- **Les variables d'environnement ne sont pas développées** dans les gabarits (`Contexte::sans_environnement`) : un webhook ne doit pas pouvoir exfiltrer l'environnement.
- Échappement selon la cible : encodage pourcent UTF-8 dans une URL (valeurs seulement) ; HTML pour un corps HTML ; JSON quand `type_contenu` est `application/json` (le gabarit fournit la structure, les valeurs sont échappées).

### 6.2 Toasts

- XML `ToastGeneric` produit par une fonction pure et échappé : titre « SyncRust : <profil> », ligne de résultat et compteurs, attribution « Simulation » le cas échéant. Aucune action, donc aucun activateur COM.
- `ToastNotificationManager::CreateToastNotifierWithId(aumid)` puis `Show`.
- Affiché seulement si le processus est dans une session interactive (`ProcessIdToSessionId` ≠ 0 et session active). Sinon : événement `notification` « toast non affiché : session non interactive ».
- **AUMID** (P1) : une application portable non empaquetée doit être inscrite pour que Windows affiche ses toasts. Proposition : `syncrust notifications enregistrer` écrit **une seule clé**, `HKCU\Software\Classes\AppUserModelId\SyncRust.Portable` (`DisplayName`, `IconUri` vers `data\syncrust.png`). `syncrust notifications desenregistrer` la retire.
- Sans inscription : un toast tenté donne l'événement « toast non affiché : identifiant non inscrit (syncrust notifications enregistrer) », une fois par exécution.

### 6.3 Webhooks

- `ureq::Agent` :
  - fournisseur ring ; `RootCerts::PlatformVerifier` ;
  - `proxy(None)` (pas de mandataire de l'environnement) ;
  - `max_redirects(0)` (une redirection est un échec cité, car le jeton pourrait suivre ailleurs) ;
  - `timeout_global(delai_s)` ; `http_status_as_error(false)`.
- Méthode : `auto` = POST si `message` n'est pas vide, sinon GET.
- Réussite = statut 2xx. Sinon, et aussi sur une erreur réseau : nouvel essai jusqu'à `essais`, avec `pause_s` entre deux.
- Échec définitif = événement `notification` `reussi:false`, « avertissement non bloquant ». **Code de retour inchangé** (P5).
- **Secrets** :
  - `url_coffre` : l'URL entière vient du coffre (les URL Discord, Slack ou ntfy contiennent souvent un jeton) ;
  - `jeton_coffre` : en-tête `Authorization: Bearer …` ;
  - au journal, l'URL est réduite à `schéma://hôte[:port]/…`, sans chemin ni requête ;
  - un corps de réponse en erreur est cité sur au plus 200 caractères, après masquage.

### 6.4 E-mail du journal

- Compte `[smtp.<nom>]` de la configuration globale.
  - `securite` : `starttls` (`Tls::Required` : **jamais** de repli en clair si le serveur n'annonce pas STARTTLS) ; `tls` (`Tls::Wrapper`, implicite, port 465) ; `aucune` (relais local sans authentification seulement, §3.3).
  - Racines de Windows, plus `certificat_ac` si fourni ; jamais `dangerous_accept_invalid_*`.
  - Identifiant et mot de passe lus dans le coffre (`Secret`, effacé après usage).
- Message :
  - `From` = `expediteur`, `To` = `a`, `Subject` = gabarit ;
  - corps HTML (résumé : en-tête et compteurs du journal HTML, erreurs) ou texte ;
  - pièce jointe selon `joindre` : `zip` (JSONL + HTML compressés, crate `zip`) ou `html`. Au-delà de `taille_max_jointe_mo`, pas de pièce jointe et une mention dans le corps.
- Un échec (connexion, TLS, authentification, refus 5xx, délai) est un événement `notification` non bloquant ; le mot de passe n'apparaît jamais dans le message.
- La pièce jointe est l'état du journal **avant** l'envoi (les événements `notification` arrivent après).

---

## 7. Sécurité

1. **Mot de passe Windows** (mode `mot_de_passe`) :
   - saisi sans écho, passé directement à `RegisterTask`, buffer effacé ;
   - jamais stocké, journalisé, affiché, mis sur une ligne de commande ni transmis au MCP ;
   - le MCP refuse ce mode (P9) ; la CI le teste avec un compte local créé pour l'occasion, comme les tests réseau v0.3.
2. **Mot de passe SMTP et jetons de webhook** : uniquement des NOMS d'entrées du coffre v0.3 dans les fichiers. Masqués dans le journal, le rapport, les erreurs et le MCP.
3. **Coffre protégé par mot de passe maître** : une tâche ou la veille ne peut pas le saisir. `syncrust planifier` et le chargement de la veille **refusent** un profil qui cite un secret (distant, réseau, archive, SMTP, webhook) si le coffre n'est pas en mode fichier-clé, avec un message qui l'explique (P8). `SYNCRUST_MOT_DE_PASSE_MAITRE` n'est jamais écrit dans une tâche.
4. **Tâches** :
   - action et arguments construits sans interpolation de texte libre (chemins vérifiés, guillemets corrects) ;
   - XML échappé ;
   - les tâches `etrangere` ne sont jamais touchées ; suppression seulement par `deplanifier`, `taches nettoyer-orphelines` (avec confirmation) ou `veille desinstaller`.
5. **Élévation** : `RunLevel = HighestAvailable` seulement si le profil le demande (`elevation = "toujours"`). L'enregistrement exige alors une console élevée : relance UAC par la CLI, jamais en silence.
6. **Mutex** : nom = empreinte (pas de chemin lisible par les autres utilisateurs).
7. **Journal HTML** : échappement total, CSP restrictive, ni script ni ressource externe.
8. **Gabarits** : aucune variable d'environnement ; échappement selon la cible.
9. **Veille** : droits de l'utilisateur, aucune élévation silencieuse ; profils limités aux motifs de `[veille] profils`. La veille n'exécute que des profils, jamais une commande reçue de l'extérieur : pas de canal d'entrée, à part l'événement nommé d'arrêt.
10. **Rotation** : ne supprime que des fichiers ordinaires au nom exact, dans le seul dossier des journaux du profil, jamais à travers un lien, jamais le journal en cours.
11. **Confinement MCP** (§8.2).

---

## 8. Tests par MCP (décision 3)

### 8.1 Récepteurs locaux intégrés (`syncrust-serveurs-test`)

```rust
pub struct OptionsServeurs { pub racine: PathBuf, pub ports: PortsPreferes /* + http 52080, smtp 52025, smtps 52465 */ }
pub struct InfosServeurs { /* v0.4 … */ pub http: u16, pub smtp: u16, pub smtps: u16,
    pub ac_smtp: PathBuf /* serveurs_test/etat/ac_test.pem */, pub compte_smtp: CompteTest }
pub struct RequeteRecue { pub methode: String, pub chemin: String /* chemin + requête, brut */,
    pub en_tetes: Vec<(String, String)> /* Authorization masqué : "Bearer ***(n)" */, pub corps: String }
pub struct MessageRecu { pub de: String, pub a: Vec<String>, pub objet: String, pub chiffre: bool,
    pub authentifie: Option<String> /* utilisateur */, pub parties: Vec<PartieRecue>, pub eml: PathBuf }
pub struct PannesHttp { pub statut: Option<u16>, pub delai_ms: u32, pub refuser: bool, pub rediriger: bool, pub echecs_avant_succes: u32 }
pub struct PannesSmtp { pub sans_starttls: bool, pub refuser_auth: bool, pub code_temporaire: bool, pub delai_ms: u32 }
impl Serveurs { pub fn requetes_recues(&self, vider: bool) -> Vec<RequeteRecue>;
                pub fn messages_recus(&self, vider: bool) -> Vec<MessageRecu>; }
```

- HTTP : HTTP/1.1 minimal en `std::net`, sur 127.0.0.1 seulement, corps limité à 1 Mio.
- SMTP : EHLO, STARTTLS (rustls serveur), TLS implicite sur un second port, AUTH PLAIN et LOGIN contre le compte de test, MAIL, RCPT, DATA, RSET, QUIT ; message limité à 25 Mio.
  - Les `.eml` sont rangés sous `serveurs_test/smtp/recus/`. Les pièces jointes extraites vont sous `serveurs_test/smtp/pieces/<n>/`, lisibles avec `syncrust_lister` et `syncrust_lister_zip`.
- Certificat SMTP signé par une **AC de test** persistée (`serveurs_test/etat/ac_test.pem`), qui sert de `certificat_ac` dans la configuration globale de recette.
- Le compte `test-smtp` est inscrit au coffre MCP par `syncrust_serveurs_test_demarrer`. Aucun mot de passe n'est renvoyé.

### 8.2 Confinement et options du serveur MCP

| Option ou règle | Effet |
|---|---|
| `--autoriser-planificateur` (coupée par défaut) | sans elle, tous les outils du Planificateur qui touchent Windows répondent « Planificateur non autorisé (option --autoriser-planificateur) ». `syncrust_tache_xml` (pur) reste permis |
| dossier imposé | `\SyncRust\Tests`, constante du code et non paramètre : aucune lecture, création, modification ni suppression ailleurs ; au plus 10 tâches |
| action des tâches de recette | `"<dossier de syncrust-mcp.exe>\syncrust-mcp.exe" --racine <racine> <mêmes options que le serveur> --executer "<profil relatif>" --declencheur planificateur` : l'exécution planifiée applique **exactement** le confinement du serveur (programmes, VSS, hôtes distants, notifications). Une tâche ne peut donc pas lancer un profil modifié après coup avec plus de droits que le MCP (P15) |
| comptes | `connecte` et `sans_mot_de_passe` seulement ; `mot_de_passe` refusé ; `RunLevel` toujours `LeastPrivilege` |
| sorties | chemins assainis (racine → `.`), SID remplacé par `<utilisateur>` |
| notifications | URL de webhook et serveur SMTP limités aux récepteurs de test démarrés (127.0.0.1, ports exacts) ; tout autre hôte refusé ; toasts permis |
| veille | dans le processus MCP, sources simulées par défaut ; exécutant interne confiné (appel de `lancer_avec_options` avec les options MCP) ; surveillance de fichiers réelle permise sous la racine seulement |
| verrou | `syncrust_verrou_tenir` : au plus 120 s, profil de la racine seulement |

### 8.3 Outils MCP v0.5

| Outil | Effet |
|---|---|
| `syncrust_executer` (+ `declencheur`, `duree_max_s`) | déclencheur simulé (filtres `pas_manuel`, journal) ; échéance courte pour tester l'abandon |
| `syncrust_lire_journal` (+ `format`) | §4.5 |
| `syncrust_journal_purger {profil}` | rotation à la demande |
| `syncrust_verrou_tenir {profil, secondes}` | tient le verrou du profil dans un fil du serveur (simule une exécution concurrente) |
| `syncrust_tache_xml {profil, compte?}` | XML généré, pur, sans Windows |
| `syncrust_planifier {profil, compte?}` | enregistre dans `\SyncRust\Tests` (ajoute l'`id` si absent) ; renvoie chemin, état, prochaine exécution |
| `syncrust_deplanifier {profil}` | supprime la tâche du profil |
| `syncrust_taches {}` | liste et diagnostique `\SyncRust\Tests` (état, dernière et prochaine exécution, dernier résultat, exécutions manquées) |
| `syncrust_tache_executer {profil, attendre_s?}` | `IRegisteredTask::Run`, puis attend la fin (au plus 120 s) et renvoie le dernier résultat |
| `syncrust_tache_modifier_externe {profil, modification}` | modifie la tâche par COM comme le ferait l'utilisateur (`heure`, `desactiver`, `action`) pour tester le diagnostic `modifiee` / `desactivee` / `chemin_obsolete` |
| `syncrust_taches_nettoyer {}` | supprime toutes les tâches de `\SyncRust\Tests`, puis le dossier (fin de recette) |
| `syncrust_executions_manquees {profil, maintenant?}` | calcul pur sur l'historique de la racine (`maintenant` injectable) |
| `syncrust_veille_demarrer {profils, horloge?: "reelle"\|"simulee", debut?}` | moteur de veille dans le serveur |
| `syncrust_veille_injecter {evenement}` | `peripherique {lettre, etiquette, numero_serie, pret}`, `raccourci {touches}`, `programme {nom, evenement}`, `inactivite {secondes}`, `reprise {}` |
| `syncrust_veille_avancer {minutes}` | horloge simulée : avance et traite les échéances |
| `syncrust_veille_etat {}` | déclencheurs, prochaines échéances, file, exécutions (profil, déclencheur, code, journal) |
| `syncrust_veille_arreter {}` | arrêt |
| `syncrust_notifier_essai {profil, canal}` | envoie une notification d'essai (toast : renvoie aussi le XML et le résultat de `Show`) |
| `syncrust_serveurs_test_*` (étendus) | `demarrer` démarre aussi HTTP et SMTP ; `configurer` accepte `PannesHttp` et `PannesSmtp` ; nouvel outil `syncrust_serveurs_test_recus {service: "http"\|"smtp", vider?}` |

---

## 9. Interfaces à figer (lot 0)

```rust
// ---------- core/src/session.rs : OptionsLancement (ajouts) ----------
pub declencheur: Declenchement,                       // défaut : Manuel
pub echeance: Option<std::time::Instant>,
pub annulation: Option<Arc<std::sync::atomic::AtomicBool>>,
pub notificateur: Option<Arc<dyn Notificateur>>,
pub config: Option<Arc<ConfigGlobale>>,
pub verrou: ModeVerrou,                               // Prendre (défaut) | DejaPris(VerrouProfil) pour la veille interne

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Declenchement { #[default] Manuel, Planificateur, Periodique, Fichiers { cote: String },
    Peripherique { lettre: String }, Raccourci { touches: String }, Programme { nom: String, evenement: String },
    OuvertureSession, Mcp }

// ---------- core/src/notification.rs ----------
pub struct FinExecution<'a> { pub profil: &'a Profil, pub rapport: &'a Rapport, pub code: i32,
    pub declencheur: &'a Declenchement, pub debut: DateTime<Local>, pub fin: DateTime<Local>,
    pub journal_jsonl: &'a Path, pub journal_html: Option<&'a Path> }
pub struct ResultatNotification { pub canal: String, pub reussi: bool, pub message: String }
pub trait Notificateur: Send + Sync {
    /// Ne panique pas, ne bloque pas plus que les délais configurés ; jamais de secret dans `message`.
    fn notifier(&self, fin: &FinExecution<'_>) -> Vec<ResultatNotification>;
}

// ---------- core/src/exclusion.rs ----------
pub struct VerrouProfil { /* HANDLE (Windows) ou File (tests) ; libéré par Drop */ }
pub enum PriseVerrou { Pris(VerrouProfil), PrisApresAbandon(VerrouProfil), Occupe }
impl VerrouProfil {
    pub fn cle(profil: &Profil, chemin: Option<&Path>) -> CleProfil;
    pub fn prendre(cle: &CleProfil) -> Result<PriseVerrou>;
    pub fn est_occupe(cle: &CleProfil) -> Result<bool>;
}

// ---------- core/src/journal ----------
impl Journal {
    pub fn ouvrir(dossier: &Path, base: &str, horodatage: &str, entete: Entete, o: &OptionsJournal) -> io::Result<Journal>;
    pub fn en_memoire() -> Journal;                   // = Journal::new() actuel (tests, plan)
    pub fn evenements(&self) -> &[Evenement];
    pub fn terminer(&mut self, fin: Fin) -> io::Result<()>;
    pub fn ajouter_notification(&mut self, n: &ResultatNotification) -> io::Result<()>;
    pub fn rendre(&self) -> io::Result<FichiersJournal>;        // HTML et texte selon les options
}
pub struct FichiersJournal { pub jsonl: PathBuf, pub html: Option<PathBuf>, pub texte: Option<PathBuf> }
// Rapport : `journal` (= .jsonl), + `journal_html`, `journal_texte`, `declencheur`, `duree_ms`.

// ---------- core/src/historique.rs ----------
pub struct EntreeHistorique { pub debut: DateTime<Local>, pub fin: Option<DateTime<Local>>, pub code: Option<i32>,
    pub declencheur: Declenchement, pub simulation: bool }
pub fn ajouter(dossier_donnees: &Path, id: &str, e: &EntreeHistorique) -> io::Result<()>;
pub fn lire(dossier_donnees: &Path, id: &str) -> io::Result<Vec<EntreeHistorique>>;

// ---------- core/src/profil_v05.rs ----------
pub struct Planification { pub actif: bool, pub type_: TypePlanification, pub debut: NaiveDateTime, /* … §3.1 */ }
pub enum TypePlanification { Quotidien, Hebdomadaire, Mensuel, UneFois, OuvertureSession }
pub enum CompteProfil { Connecte, MotDePasse, SansMotDePasse }
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Declencheur { Periodique(DeclPeriodique), Fichiers(DeclFichiers), Peripherique(DeclPeripherique),
    Raccourci(DeclRaccourci), Programme(DeclProgramme) }      // + champs communs : actif, interactif
pub struct Notifications { /* §3.1 */ }  pub struct OptionsJournal { /* §3.1 */ }
pub fn inserer_id(texte_toml: &str) -> Result<(String, String)>;  // (nouveau texte, id) ; erreur si `id` existe

// ---------- planif ----------
pub trait Planificateur { /* §5.2 */ }
pub fn generer_xml(p: &Profil, chemin_profil: &Path, cible: &CibleAction, utilisateur_sid: &str) -> Result<String>;
pub fn diagnostiquer(t: &TacheLue, profil: Option<&Profil>, cible: &CibleAction) -> Diagnostic;
pub fn occurrences(p: &Planification, depuis: DateTime<Local>, jusqu_a: DateTime<Local>) -> Vec<DateTime<Local>>;
pub fn manquees(p: &Planification, h: &[EntreeHistorique], enregistree: DateTime<Local>, maintenant: DateTime<Local>) -> Vec<DateTime<Local>>;
pub trait Horloge; pub trait Executant; pub enum Evenement; pub enum Decision; pub struct MoteurVeille; // §5.4
```

Le lot 0 livre ces signatures avec des corps complets là où c'est court et central (`exclusion.rs`, `historique.rs`, `journal/{mod,schema,texte}.rs`, `inserer_id`, `config_globale.rs`, `PlanificateurMemoire`, `verifier_coherence`). Les autres corps renvoient `Erreur::NonImplemente("lot X")` ; `todo!()` est interdit.

---

## 10. Lots

Fichiers « possédés » par lot, pour limiter les conflits. Règles AGENTS.md : français, `Erreur`, pas d'`unwrap` hors tests, simulation étanche, option pilotable par MCP (+ test `stdio`), `fmt`/`clippy -D warnings`/`test`/`build --release` verts.

### Lot 0 : socle (série, fusionné avant les autres)

Développeur Rust, effort `high`. Environ 1 800 lignes avec les tests.

- **Contenu** :
  - **Dépendances** : `[workspace.dependencies]` (§2.1), crates `syncrust-planif` et `syncrust-notif` (squelettes documentés), `Cargo.lock` en une fois, version 0.5.0.
  - **Profil et configuration** : tout le §3 (types, sérialisation, défauts non réécrits, `verifier_coherence`, `inserer_id`, `ConfigGlobale`).
  - **Journal** : `Journal` réécrit sur des événements (API existante conservée), `schema.rs`, `texte.rs`, JSONL au fil de l'eau, noms uniques `.jsonl`, `Rapport.journal*`. Stubs `html.rs`, `rotation.rs`, `lecture.rs`.
  - **Exécution unique** : `exclusion.rs` complet ; intégration dans `lancer_avec_options` (étapes 2 et 10 du §1.4) ; `historique.rs` complet.
  - **Accroches** : `OptionsLancement` (§9), appel du `Notificateur`, événement `notification`, `Declenchement` dans l'en-tête et le rapport.
  - **Traits et faux** : `Planificateur` + `PlanificateurMemoire` ; `Horloge`, `Executant`, `Evenement`, `Decision` ; `Notificateur` + `NotificateurMemoire` (tests).
  - **CLI** : `syncrust-cli` en bibliothèque + `syncrust` + `syncrustw` (`#![windows_subsystem = "windows"]`) ; `run --declencheur --donnees --duree-max` ; erreurs de `syncrustw` avant journal dans `data\journaux\lancement_*.jsonl` ; sous-commandes en bouchons.
  - **MCP** : `Config += autoriser_planificateur` ; analyse de l'option ; fichiers `outils_{journal,exclusion,planificateur,veille,notifications}.rs` (`liste()`/`appeler()` vides) branchés dans `outils.rs` ; `syncrust_executer` renvoie le texte rendu du JSONL et `journaux` ; `syncrust_lire_journal` liste aussi les `.jsonl` et les rend en texte (minimum de compatibilité).
  - **CI** : étapes du §12.3 (sans les tests réels du Planificateur, qui arrivent avec le lot C).
- **Critères d'acceptation** :
  - [ ] Suite v0.4 verte, avec seulement des changements mécaniques (journal en `.jsonl` ; les tests qui lisaient `.log` passent par le rendu texte).
  - [ ] Aller-retour TOML de profils v0.1 à v0.4 identique (tests existants + 5 profils de `readme_toml.rs`).
  - [ ] Table de tests de `verifier_coherence` v0.5 (§3.3) et de `ConfigGlobale::verifier`.
  - [ ] `inserer_id` : commentaires et ordre préservés, BOM géré, refus si `id` existe ; le profil résultant se relit avec le même contenu, plus `id`.
  - [ ] Journal : rendu texte d'une exécution **identique octet pour octet** au journal v0.4 du même scénario (horloge figée) ; JSONL valide, `v = 1` sur chaque ligne ; journal présent et « incomplet » si le processus s'arrête avant `fin` (test par sous-processus).
  - [ ] Verrou : deux `lancer_avec_options` simultanés sur le même profil (deux fils) ⇒ un code 3 « déjà en cours » et aucune action du second ; profils différents en parallèle permis ; verrou relâché après une panique (`catch_unwind`).
  - [ ] Historique : début et fin ajoutés en exécution réelle et en simulation (`simulation: true`) ; rien pour `calculer_plan`.
  - [ ] `NotificateurMemoire` appelé une fois, après `fin` ; ses résultats sont dans le JSONL ; code de retour inchangé même si un canal échoue.
  - [ ] `cargo tree -p syncrust-core -e normal` ne contient ni `ureq`, ni `lettre`, ni `notify`, ni `roxmltree`.

### Lot A : journal HTML, rotation, lecture (cœur, peu sensible)

Développeur, effort `medium`.

- **Fichiers possédés** : `core/src/journal/{html,rotation,lecture}.rs`, `core/tests/v05_journal.rs`, `cli/src/journal.rs`, `mcp/src/outils_journal.rs`, partie `syncrust_lire_journal` de `mcp/src/outils.rs`, `mcp/tests/stdio_v05_journal.rs`.
- **Contenu** : §4.3 à §4.5 ; `syncrust journal <fichier|dossier|profil> [--format texte|html|json|resume] [--ouvrir]`, `syncrust journal purger <profil>` ; rotation appelée par le moteur (étape 9).
- **Critères d'acceptation** :
  - [ ] HTML : aucune occurrence de `<script`, `src=`, `href="http`, `@import`, `url(` ; nom `<script>…` échappé ; CSP présente ; validation de structure (balises fermées) par un analyseur de test.
  - [ ] Rotation : table de cas (N seul, D seul, N et D, jours sans exécution, `_2`, anciens `.log`, fichier étranger `Photos_notes.txt` jamais touché, lien jamais suivi, journal en cours gardé, profil `A` et profil `A_B` dans le même dossier).
  - [ ] Lecture : JSONL tronqué en milieu de ligne ⇒ « incomplet », lignes valides gardées ; champ inconnu ignoré ; `.log` v0.4 lu.
  - [ ] MCP : `syncrust_lire_journal` dans les quatre formats ; dossier listant `.jsonl` et `.log`.

### Lot B : échéance et annulation (cœur, sensible)

Développeur, effort `high`.

- **Fichiers possédés** : `core/src/executer.rs`, `core/src/distant/executer.rs`, `core/src/scan.rs`, `core/src/distant/scan.rs` (contrôles seulement), `core/tests/v05_echeance.rs`, `mcp/src/outils_exclusion.rs`, `mcp/tests/stdio_v05_exclusion.rs`.
- **Contenu** : §5.7 ; outils `syncrust_verrou_tenir` et paramètres `duree_max_s` et `declencheur` de `syncrust_executer`.
- **Critères d'acceptation** :
  - [ ] Échéance dépassée pendant le scan ou entre deux actions (disque et `EmplacementMemoire`) ⇒ abandon code 3 « durée maximale dépassée », aucun fichier à moitié copié, aucun `*.syncrust.tmp` restant côté disque, état de base non enregistré, actions restantes comptées au journal.
  - [ ] Annulation : même comportement, message « exécution annulée ».
  - [ ] Synchro interrompue puis relancée : aucune suppression propagée par erreur (l'état n'a pas été enregistré).
  - [ ] Sans échéance ni annulation : suites v0.2 à v0.4 identiques.
  - [ ] MCP : `syncrust_verrou_tenir` puis `syncrust_executer` ⇒ code 3 « déjà en cours ».

### Lot C : Planificateur de tâches, calendrier, exécutions manquées

Développeur, effort `high`.

- **Fichiers possédés** : `planif/src/tache/{xml,lecture,com}.rs`, `planif/src/{calendrier,manquees}.rs`, `planif/tests/v05_{xml,calendrier,manquees}.rs`, `planif/tests/v05_planificateur_windows.rs`, `planif/tests/donnees/*.xml` (attendus), `cli/src/{planifier,taches}.rs`, `mcp/src/outils_planificateur.rs`, `mcp/tests/stdio_v05_planificateur.rs`, mode `--executer` de `mcp/src/main.rs`.
- **Contenu** : §5.2, §5.3, §8.2 (partie Planificateur) ; `syncrust planifier <profil> [--compte …] [--xml] [--oui]`, `syncrust deplanifier <profil>`, `syncrust taches [lister|verifier|reparer|nettoyer-orphelines|executer <profil>]`.
- **Critères d'acceptation** :
  - [ ] XML : fichiers attendus pour chaque type, chaque compte, répétition, `dernier` jour du mois, ouverture de session, échappement d'un nom `A & <B>`, chemins avec espaces et accents.
  - [ ] Relecture : un XML reformaté (ordre, espaces, valeurs par défaut explicites) est `ok` ; chaque champ modifié donne `modifiee` avec ce champ ; `orpheline`, `a_mettre_a_jour`, `chemin_obsolete`, `desactivee`, `etrangere`.
  - [ ] Calendrier : tables d'occurrences, dont les changements d'heure de mars et d'octobre (Europe/Paris), le 31 du mois, `dernier`, une répétition qui traverse minuit.
  - [ ] Manquées : grâce de 12 min (11 min 59 s : non manquée ; 12 min 01 s : manquée), simulation ignorée, rien avant l'enregistrement.
  - [ ] **CI Windows réelle** (§12.3) : enregistrement dans `\SyncRust\CI-<id>`, relecture `ok`, `Run`, code et journal relus, modification par COM détectée, suppression ; S4U et `mot_de_passe` avec un compte local de test ; `NextRunTime` égal à `occurrences()` pour 5 calendriers.
  - [ ] Mot de passe absent de tout journal, sortie et message d'erreur (test de recherche dans les sorties CI).
  - [ ] MCP : refus sans `--autoriser-planificateur` ; aucune tâche hors `\SyncRust\Tests` (test : le chemin demandé est ignoré) ; `mot_de_passe` refusé ; tâche de recette exécutée par `syncrust-mcp.exe --executer` avec le confinement du serveur (profil avec `programme_avant` refusé à l'exécution planifiée).

### Lot E : récepteurs HTTP et SMTP de test

Développeur, effort `medium`. Peut démarrer avec A, B et C.

- **Fichiers possédés** : `serveurs-test/src/{http,smtp,ac}.rs`, modifications de `serveurs-test/src/{lib,materiel}.rs`, `serveurs-test/tests/{http,smtp}.rs`, `mcp/src/outils_serveurs_test.rs`, `mcp/tests/stdio_v05_recepteurs.rs`.
- **Contenu** : §8.1 et outils associés.
- **Critères d'acceptation** :
  - [ ] Écoute sur 127.0.0.1 seulement ; tailles bornées ; `..` impossible dans les noms de pièces extraites.
  - [ ] SMTP : STARTTLS et TLS implicite avec l'AC de test (client lettre dans le test) ; AUTH refusée sur mauvais mot de passe ; `sans_starttls` observable.
  - [ ] HTTP : statut, délai, refus, redirection et `echecs_avant_succes` observables.
  - [ ] MCP : `demarrer` renvoie les ports `http`, `smtp`, `smtps` et `ac_smtp` ; `test-smtp` au coffre ; aucun mot de passe dans les réponses ; `recus` avec `vider`.

### Lot D : notifications (après E)

Développeur, effort `medium`.

- **Fichiers possédés** : `notif/src/**`, `notif/tests/v05_{webhook,email,decision,gabarit,toast}.rs`, `cli/src/notifications.rs`, `mcp/src/outils_notifications.rs`, `mcp/tests/stdio_v05_notifications.rs`.
- **Contenu** : §6 ; `syncrust notifications essayer <profil> [--canal …]`, `syncrust notifications enregistrer|desenregistrer` (si P1 est accepté) ; injection du `Notificateur` réel par la CLI et le MCP.
- **Critères d'acceptation** :
  - [ ] Décision : table `quand` × code × simulation × déclencheur.
  - [ ] Gabarits : variables, échappements URL, HTML et JSON (valeur contenant `"`, `&`, `<`, espace, accent) ; `%PATH%` d'environnement **non** développé.
  - [ ] Webhook contre le récepteur : POST si message, GET sinon ; statut 500 puis réussite au second essai ; délai ⇒ échec non bloquant (code de retour inchangé) ; redirection ⇒ échec ; `jeton_coffre` reçu masqué ; URL réduite au journal ; `url_coffre`.
  - [ ] E-mail contre le récepteur : STARTTLS exigé (serveur sans STARTTLS ⇒ échec, jamais d'envoi en clair) ; TLS implicite ; pièce jointe ZIP contenant `.jsonl` et `.html` ; taille maximale ⇒ pas de pièce jointe et mention ; mauvais mot de passe ⇒ échec sans fuite.
  - [ ] Toast : XML pur échappé (test Linux) ; sous Windows, `Show` appelé (CI : pas d'affichage vérifiable, voir §12.5).
  - [ ] MCP : URL ou serveur SMTP hors récepteurs de test refusés.

### Lot F : veille

Développeur, effort `high` pour le moteur, `medium` pour les sources.

- **Fichiers possédés** : `planif/src/veille/**`, `planif/tests/v05_veille_*.rs`, `cli/src/veille.rs`, `mcp/src/outils_veille.rs`, `mcp/tests/stdio_v05_veille.rs`.
- **Contenu** : §5.4 et §5.5 ; `syncrust veille [--profils …]`, `veille arreter|etat` ; outils MCP de la veille (horloge simulée, injection).
- **Critères d'acceptation** (moteur pur, horloge simulée, exécutant factice) :
  - [ ] Périodique : fenêtre (y compris à cheval sur minuit), jours, inactivité, `au_demarrage`, reprise après veille = une seule exécution.
  - [ ] Fichiers : rafale de 50 événements ⇒ une exécution après le délai de calme ; événements pendant l'exécution et 2 s après ignorés ; `*.syncrust.tmp`, `$SRV$` et fichiers exclus ignorés ; essai réel `notify` sous Linux et Windows (CI).
  - [ ] Périphérique : filtres et jokers sans casse ; double notification ⇒ une exécution ; volume non prêt puis prêt ⇒ une exécution ; volume déjà présent ignoré.
  - [ ] Raccourci : analyse (`Ctrl+Alt+S`, `Win+F12`, refus de `S` seul) ; doublon entre profils refusé au chargement.
  - [ ] Programme : démarrage, arrêt de la dernière instance seulement, délai.
  - [ ] File d'attente : `true` ⇒ séquentiel et coalescence ; `false` ⇒ parallèle entre profils, refus pour un profil occupé.
  - [ ] Rechargement d'un profil modifié ; profil invalide désactivé sans arrêter la veille.
  - [ ] MCP : chaque type de déclencheur déroulé par `syncrust_veille_injecter` ou `syncrust_veille_avancer`, exécutions visibles dans `syncrust_veille_etat`.

### Lot G : intégration, ouverture de session, recette, documentation

Développeur, effort `medium` ; puis Testeur ; puis Documentaliste.

- **Fichiers possédés** : `cli/src/main.rs` (affichage), `syncrust veille installer|desinstaller`, signalement des exécutions manquées dans la veille, `mcp/tests/stdio_v05_bout_en_bout.rs`, `docs/recette/tests_v0.5.0.json` et `RECETTE_v0.5.0.html`, `docs/ARCHITECTURE.md` (sections v0.5), README, CHANGELOG, `release.yml` (ajout de `syncrustw.exe` au zip).
- **Critères d'acceptation** :
  - [ ] Bout en bout MCP : profil planifié dans `\SyncRust\Tests`, exécuté par le Planificateur, journal HTML et JSONL produits, webhook et e-mail reçus par les récepteurs, nettoyage.
  - [ ] `veille installer` : tâche `\SyncRust\Veille` correcte (CI : XML relu) ; `desinstaller` la supprime.
  - [ ] Recette générée par `generer_recette.py`.

---

## 11. Ordre et dépendances

1. **Lot 0** (série), fusionné sur `v0.5`, CI verte. Ouvrir tôt la PR brouillon `v0.5` → `main` pour que la CI Windows tourne à chaque poussée.
2. **Vague 1, en parallèle (3 développeurs)** :
   - **B** (court, cœur) puis **A** pour le même développeur : ils touchent le cœur, mais pas les mêmes fichiers ;
   - **C** ;
   - **E**.
3. **Vague 2, en parallèle** : **D** (a besoin des récepteurs de E) et **F** (n'a besoin que du lot 0 ; ses toasts « interactif » passent par le `Notificateur` du lot D, mais sont testés avec le faux).
4. **Vague 3** : **G**, puis Réflecteur sur l'ensemble, PR, artefact, recette MCP.
5. **Ordre de fusion conseillé** : B, A, E, C, D, F, G. B est relu en premier, seul, parce qu'il touche les exécuteurs (risque de perte de données).

---

## 12. Plan de tests

### 12.1 Tests unitaires (Linux et Windows)

- **Purs** :
  - profil v0.5 et aller-retour ; `inserer_id` ; `ConfigGlobale` ;
  - journal : schéma, rendu texte identique au v0.4, HTML échappé, rotation, lecture tolérante ;
  - XML des tâches (fichiers attendus) et diagnostic ; calendrier (changements d'heure) ; exécutions manquées ;
  - moteur de veille (horloge simulée) ; filtres, jokers, raccourcis, fenêtres horaires ;
  - décision de notification ; gabarits et échappements ; XML des toasts.
- **Verrou** : `File::try_lock` sous Linux ; mutex nommé sous Windows (CI).

### 12.2 Intégration (Linux et CI Windows)

- `notif/tests` : webhooks et e-mail contre les récepteurs de `syncrust-serveurs-test`, démarrés dans le test (ports éphémères).
- `planif/tests/v05_veille_fichiers.rs` : `notify` réel sur un `tempfile`, délai de calme court.
- `mcp/tests/stdio_v05_*.rs` : serveur MCP lancé avec `--racine <tmp> --serveurs-test` (et `--autoriser-planificateur` pour les tests Windows marqués `#[cfg(windows)]`).
- Cas de perte de données obligatoires (AGENTS.md §4), revus pour la v0.5 :
  - deux exécutions simultanées (verrou) ;
  - interruption par l'échéance et par l'annulation (état non enregistré, synchro relancée sans suppression propagée) ;
  - simulation sans effet (pas d'historique « réel », aucune notification si `pas_en_simulation`) ;
  - déclencheur de fichiers sans boucle sur ses propres écritures.

### 12.3 CI (`ci.yml`)

- `cargo test --workspace` couvre l'unitaire et l'intégration.
- **Nouvelle étape** : `syncrust-core` sans réseau ni surveillance :
  ```pwsh
  $t = cargo tree -p syncrust-core -e normal --prefix none
  if ($t -match '^(ureq|lettre|notify|roxmltree) ') { exit 1 }
  ```
- **Nouvelle étape**, « Planificateur réel » (le runner est administrateur) :
  - `cargo test -p syncrust-planif --test v05_planificateur_windows -- --include-ignored --test-threads=1` ;
  - avec `SYNCRUST_CI_ADMIN=1` et un compte local `sr_planif` créé comme `sr_test` (mot de passe aléatoire), pour `mot_de_passe` et S4U ;
  - le test supprime toujours `\SyncRust\CI-<id>`, même en échec (garde de destruction). Une étape `if: always()` en PowerShell supprime les restes : `Get-ScheduledTask -TaskPath '\SyncRust\CI-*'`, puis `Unregister-ScheduledTask` ;
  - `InteractiveToken` : enregistrement et relecture seulement, car le runner n'a pas forcément de session interactive (R16).
- **Nouvelle étape**, « veille réelle » : mutex `Global\`, fenêtre cachée créée, `RegisterHotKey` d'un raccourci rare réussi puis libéré, sondage ToolHelp qui voit un `ping -n 5 127.0.0.1` démarrer puis s'arrêter (`continue-on-error: true` au départ).
- `syncrustw.exe` présent dans l'artefact ; taille des exécutables affichée.
- Contrôles existants inchangés (serveurs de test hors de `syncrust.exe`, pas d'aws-lc, MSRV 1.89).

### 12.4 Recette MCP (`docs/recette/tests_v0.5.0.json`)

**Prérequis** : `syncrust-mcp.exe` **et** `syncrustw.exe` de l'artefact dans le même dossier ; serveur lancé avec `--racine <dossier de test> --serveurs-test --autoriser-planificateur`. Dossier de travail : `r05/`. Ports par défaut : HTTP 52080, SMTP 52025, SMTPS 52465. Les tests « Utilisateur » sont regroupés à la fin.

```json
{
 "intro": "Recette de la v0.5.0 (planification, veille, journaux, notifications). Prérequis : syncrust-mcp.exe et syncrustw.exe de l'artefact dans le même dossier ; serveur MCP lancé avec --racine <dossier de test> --serveurs-test --autoriser-planificateur. Toutes les tâches sont créées dans \\SyncRust\\Tests et supprimées en R-90. Les récepteurs HTTP et SMTP écoutent sur 127.0.0.1 (ports 52080, 52025, 52465 ; remplacer si R-00 en donne d'autres). Les tests U-xx demandent une action physique de l'utilisateur.",
 "tests": [
  {"id":"R-00","s":"Préparation","t":"Version, récepteurs, coffre, configuration globale",
   "steps":"MCP syncrust_version {}\nMCP syncrust_serveurs_test_demarrer {}\nMCP syncrust_secret_lister {}\nMCP syncrust_ecrire_fichier {\"chemin\":\"data/syncrust.toml\",\"contenu\":\"version = 1\\n[smtp.test]\\nserveur = \\\"127.0.0.1\\\"\\nport = 52025\\nsecurite = \\\"starttls\\\"\\nidentifiant = \\\"test-smtp\\\"\\nexpediteur = \\\"SyncRust <syncrust@test.invalid>\\\"\\ncertificat_ac = 'serveurs_test/etat/ac_test.pem'\\n\"}",
   "att":"Version 0.5.0. demarrer renvoie http, smtp, smtps, ac_smtp et les ports v0.4. secret_lister contient test-smtp (nom seulement). Aucun mot de passe dans les réponses."},
  {"id":"R-01","s":"Compatibilité","t":"Profil v0.4 sans nouvelle section : comportement et réécriture inchangés",
   "steps":"MCP syncrust_creer_profil {\"nom\":\"r05/c1\",\"gauche\":\"r05/c1/g\",\"droite\":\"r05/c1/d\",\"mode\":\"miroir\"}\nMCP syncrust_ecrire_fichier {\"chemin\":\"r05/c1/g/a.txt\",\"contenu\":\"a\"}\nMCP syncrust_executer {\"profil\":\"r05/c1.toml\",\"simulation\":false}",
   "att":"code_retour 0, copies 1. journal (texte) au format v0.4 « [AAAA-MM-JJ HH:MM:SS] … ». journaux.jsonl et journaux.html existent ; journaux.texte est null. Le profil ne contient ni id, ni [planification], ni [journal]."},
  {"id":"R-02","s":"Journal","t":"JSON Lines : en-tête, lignes, fin ; v = 1 partout",
   "steps":"MCP syncrust_lire_journal {\"chemin\":\"<journaux.jsonl de R-01>\",\"format\":\"json\"}",
   "att":"Premier événement type debut (profil c1, mode miroir, simulation false, declencheur manuel ou mcp, version 0.5.0) ; dernier type fin (resultat reussite, code 0, rapport.copies 1) ; chaque objet a v = 1."},
  {"id":"R-03","s":"Journal","t":"HTML autonome et échappé",
   "steps":"MCP syncrust_ecrire_fichier {\"chemin\":\"r05/c1/g/<script>x</script>.txt\",\"contenu\":\"x\"}\nMCP syncrust_executer {\"profil\":\"r05/c1.toml\",\"simulation\":false,\"verbeux\":true}\nMCP syncrust_lire_journal {\"chemin\":\"<journaux.html>\",\"format\":\"html\"}",
   "att":"Le HTML contient une balise meta Content-Security-Policy, aucun « <script », aucun « src= », aucun « http:// » ni « https:// » ; le nom apparaît échappé « &lt;script&gt;x&lt;/script&gt;.txt »."},
  {"id":"R-04","s":"Journal","t":"Option texte et lecture des anciens .log",
   "steps":"Ajouter « [journal]\\ntexte = true » à r05/c1.toml (syncrust_ecrire_fichier)\nMCP syncrust_executer {\"profil\":\"r05/c1.toml\",\"simulation\":true}\nMCP syncrust_lire_journal {\"chemin\":\"r05/journaux\"}",
   "att":"journaux.texte non nul (.log) ; la liste du dossier contient les .jsonl et les .log ; lire un .log renvoie son texte brut."},
  {"id":"R-05","s":"Rotation","t":"N journaux et D jours distincts, N prioritaire ; fichier étranger intact",
   "steps":"Créer par syncrust_ecrire_fichier, dans r05/rot/journaux : rot_20261201-100000.jsonl, rot_20261201-110000.jsonl, rot_20261203-100000.jsonl, rot_20261203-100000.html, rot_20261205-100000.log, rot_20261206-100000_2.jsonl, rot_notes.txt\nProfil r05/rot.toml avec [journal] garder_nombre = 3, garder_jours = 4\nMCP syncrust_executer {\"profil\":\"r05/rot.toml\",\"simulation\":true}\nMCP syncrust_lister {\"chemin\":\"r05/rot/journaux\"}",
   "att":"Restent : le journal de l'exécution (aujourd'hui), rot_20261206-100000_2.jsonl, rot_20261205-100000.log et rot_notes.txt. D = 4 garderait aussi le 03/12, mais N = 3 l'emporte. Supprimés : les deux groupes du 01/12 et le groupe du 03/12 (.jsonl et .html)."},
  {"id":"R-06","s":"Exécution unique","t":"Profil déjà en cours : abandon code 3",
   "steps":"MCP syncrust_verrou_tenir {\"profil\":\"r05/c1.toml\",\"secondes\":20}\nMCP syncrust_executer {\"profil\":\"r05/c1.toml\",\"simulation\":false}",
   "att":"code_retour 3, rapport.abandon « une exécution de ce profil est déjà en cours », aucune copie, journal écrit. Après 20 s, une nouvelle exécution donne 0."},
  {"id":"R-07","s":"Exécution unique","t":"Durée maximale dépassée : abandon propre",
   "steps":"MCP syncrust_ecrire_fichier {\"chemin\":\"r05/dm/g/f.bin\",\"contenu\":\"abcdefghij\",\"repeter\":3000000} (×5 fichiers)\nProfil r05/dm.toml (sauvegarde)\nMCP syncrust_executer {\"profil\":\"r05/dm.toml\",\"simulation\":false,\"duree_max_s\":1}\nMCP syncrust_lister {\"chemin\":\"r05/dm/d\",\"avec_temporaires\":true}",
   "att":"code_retour 3, abandon « durée maximale dépassée » ; les fichiers présents à droite sont complets (tailles égales à la source) ; aucun *.syncrust.tmp."},
  {"id":"R-10","s":"Planificateur","t":"XML généré (pur)",
   "steps":"Profil r05/p1.toml avec [planification] type = \"hebdomadaire\", debut = \"2027-01-04T21:30\", jours = [\"lun\",\"jeu\"], compte = \"connecte\", rattrapage = true, duree_max_min = 30\nMCP syncrust_tache_xml {\"profil\":\"r05/p1.toml\"}",
   "att":"XML schéma 1.3 : CalendarTrigger/ScheduleByWeek avec Monday et Thursday, StartBoundary 2027-01-04T21:30:00 sans fuseau, LogonType InteractiveToken, MultipleInstancesPolicy IgnoreNew, StartWhenAvailable true, ExecutionTimeLimit PT45M, Exec avec --declencheur planificateur, élément Data contenant syncrust et l'id."},
  {"id":"R-11","s":"Planificateur","t":"Enregistrement dans \\SyncRust\\Tests et id ajouté",
   "steps":"MCP syncrust_planifier {\"profil\":\"r05/p1.toml\"}\nMCP syncrust_taches {}\nMCP syncrust_lire_journal {\"chemin\":\"r05/p1.toml\"} (lecture brute d'un fichier texte)",
   "att":"Tâche \\SyncRust\\Tests\\p1 (xxxxxxxx) à l'état ok, prochaine exécution le 04/01/2027 21:30. Le profil commence par id = \"…\" et ses commentaires sont conservés."},
  {"id":"R-12","s":"Planificateur","t":"Exécution réelle par le Planificateur, journal et code",
   "steps":"MCP syncrust_ecrire_fichier {\"chemin\":\"r05/p1/g/x.txt\",\"contenu\":\"x\"}\nMCP syncrust_tache_executer {\"profil\":\"r05/p1.toml\",\"attendre_s\":60}\nMCP syncrust_lire_journal {\"chemin\":\"r05/journaux\"}",
   "att":"dernier_resultat 0 ; un nouveau journal p1_*.jsonl dont l'en-tête a declencheur planificateur ; r05/p1/d/x.txt existe."},
  {"id":"R-13","s":"Planificateur","t":"Confinement : la tâche applique les règles du serveur",
   "steps":"Ajouter un [programme_avant] à r05/p1.toml (syncrust_ecrire_fichier)\nMCP syncrust_tache_executer {\"profil\":\"r05/p1.toml\",\"attendre_s\":60}",
   "att":"dernier_resultat 2 ; le journal indique le refus des programmes (option --autoriser-programmes absente). Retirer ensuite le programme."},
  {"id":"R-14","s":"Planificateur","t":"Diagnostic : modifiée, désactivée, à mettre à jour, orpheline",
   "steps":"MCP syncrust_tache_modifier_externe {\"profil\":\"r05/p1.toml\",\"modification\":\"heure\"}\nMCP syncrust_taches {}\nMCP syncrust_planifier {\"profil\":\"r05/p1.toml\"}\nMCP syncrust_tache_modifier_externe {\"profil\":\"r05/p1.toml\",\"modification\":\"desactiver\"}\nMCP syncrust_taches {}\nModifier jours = [\"mar\"] dans r05/p1.toml\nMCP syncrust_taches {}\nSauvegarder le texte de p1.toml (syncrust_lire_journal) puis MCP syncrust_supprimer r05/p1.toml\nMCP syncrust_taches {}",
   "att":"Successivement : modifiee (champ déclencheur), ok après replanification, desactivee, a_mettre_a_jour, orpheline. Remettre p1.toml."},
  {"id":"R-15","s":"Planificateur","t":"Compte sans mot de passe (S4U) ; mode mot_de_passe refusé par MCP",
   "steps":"Profil r05/p2.toml, [planification] type = \"une_fois\", debut = <maintenant + 1 jour>, compte = \"sans_mot_de_passe\"\nMCP syncrust_planifier {\"profil\":\"r05/p2.toml\"}\nMCP syncrust_tache_executer {\"profil\":\"r05/p2.toml\",\"attendre_s\":60}\nMCP syncrust_planifier {\"profil\":\"r05/p2.toml\",\"compte\":\"mot_de_passe\"}",
   "att":"LogonType S4U, exécution réussie (dernier_resultat 0, journal declencheur planificateur). Le mode mot_de_passe est refusé : « non disponible par MCP »."},
  {"id":"R-16","s":"Planificateur","t":"Aucune tâche hors \\SyncRust\\Tests",
   "steps":"MCP syncrust_taches {}\n(PowerShell, par l'utilisateur ou le Recetteur s'il dispose d'un shell) Get-ScheduledTask -TaskPath '\\SyncRust\\*' | Select TaskPath, TaskName",
   "att":"Toutes les tâches créées par la recette sont sous \\SyncRust\\Tests\\. Aucune ailleurs."},
  {"id":"R-17","s":"Exécutions manquées","t":"Grâce de 12 minutes",
   "steps":"Profil r05/m1.toml avec id fixé et [planification] quotidien debut = \"2026-12-01T10:00\"\nÉcrire data/planif/historique/<id>.jsonl avec un début réel le 2026-12-02 à 10:05 et une simulation le 2026-12-03 à 10:00\nMCP syncrust_executions_manquees {\"profil\":\"r05/m1.toml\",\"maintenant\":\"2026-12-04T10:13\"}",
   "att":"Manquées : 2026-12-03 10:00 (la simulation ne compte pas) et 2026-12-04 10:00 (12 min 59 s > grâce). 2026-12-02 n'est pas manquée. Avec maintenant 2026-12-04T10:11, le 04/12 n'est pas encore manqué."},
  {"id":"R-20","s":"Veille","t":"Périodique avec fenêtre et jours (horloge simulée)",
   "steps":"Profil r05/v1.toml avec [[declencheurs]] type = \"periodique\", toutes_les_min = 60, fenetre = \"08:00-10:00\"\nMCP syncrust_veille_demarrer {\"profils\":[\"r05/v1.toml\"],\"horloge\":\"simulee\",\"debut\":\"2026-12-14T07:30\"}\nMCP syncrust_veille_avancer {\"minutes\":180}\nMCP syncrust_veille_etat {}",
   "att":"Exécutions à 08:00 et 09:00 seulement (rien à 07:30, ni à 10:00 ou après) ; chaque journal a declencheur periodique."},
  {"id":"R-21","s":"Veille","t":"Fichiers : délai de calme, pas de boucle sur ses propres écritures",
   "steps":"Profil r05/v2.toml (synchro) avec [[declencheurs]] type = \"fichiers\", cotes = \"les_deux\", calme_s = 3\nMCP syncrust_veille_demarrer {\"profils\":[\"r05/v2.toml\"]}\nÉcrire 5 fichiers dans r05/v2/g à moins d'une seconde d'intervalle ; attendre 10 s\nMCP syncrust_veille_etat {}\nAttendre 15 s ; MCP syncrust_veille_etat {}",
   "att":"Une seule exécution (5 copies vers d) ; aucune seconde exécution déclenchée par les écritures de la synchro dans d."},
  {"id":"R-22","s":"Veille","t":"Insertion de périphérique simulée : filtres, BitLocker, doublon",
   "steps":"Profil r05/v3.toml avec [[declencheurs]] type = \"peripherique\", etiquette = \"sauv*\", numero_serie = \"1A2B-*\"\nMCP syncrust_veille_demarrer {\"profils\":[\"r05/v3.toml\"],\"horloge\":\"simulee\"}\nMCP syncrust_veille_injecter {\"evenement\":{\"type\":\"peripherique\",\"lettre\":\"F\",\"etiquette\":\"AUTRE\",\"numero_serie\":\"1A2B-0000\",\"pret\":true}}\nMCP syncrust_veille_injecter {… \"etiquette\":\"SAUVEGARDE\",\"numero_serie\":\"1A2B-3C4D\",\"pret\":false}\nMCP syncrust_veille_injecter {… même volume, \"pret\":true}\nMCP syncrust_veille_injecter {… même volume, \"pret\":true}\nMCP syncrust_veille_avancer {\"minutes\":1}\nMCP syncrust_veille_etat {}",
   "att":"Une seule exécution (declencheur peripherique, lettre F) ; le volume AUTRE est ignoré ; le volume non prêt n'a rien déclenché ; la seconde arrivée prête est un doublon ignoré."},
  {"id":"R-23","s":"Veille","t":"Raccourci et programme simulés",
   "steps":"Profil r05/v4.toml avec un raccourci Ctrl+Alt+F11 et un programme evenement = \"arret\", nom = \"note*.exe\"\nDémarrer la veille (horloge simulée)\nInjecter raccourci Ctrl+Alt+F11 ; injecter programme notepad.exe demarre ; injecter notepad.exe arrêt ; avancer de 1 min\nMCP syncrust_veille_etat {}",
   "att":"Deux exécutions : declencheur raccourci, puis programme (après l'arrêt seulement, pas au démarrage)."},
  {"id":"R-24","s":"Veille","t":"File d'attente et coalescence",
   "steps":"data/syncrust.toml : [veille] file_attente = true\nDeux profils r05/v5a et r05/v5b avec un raccourci chacun ; v5a avec 5 fichiers de 30 Mo\nInjecter v5a, puis v5b, puis v5b, puis v5b\nMCP syncrust_veille_etat {} pendant puis après",
   "att":"Pendant : v5a en cours, v5b en file une seule fois. Après : v5a puis v5b, jamais en même temps ; deux exécutions au total."},
  {"id":"R-25","s":"Veille","t":"Profil invalide rechargé : veille maintenue",
   "steps":"Pendant que la veille tourne, écrire un TOML invalide dans r05/v4.toml\nMCP syncrust_veille_etat {}\nRestaurer le profil\nMCP syncrust_veille_etat {}",
   "att":"v4 désactivé avec une erreur au journal de la veille, les autres profils toujours actifs ; v4 de nouveau actif après restauration."},
  {"id":"R-30","s":"Webhooks","t":"POST si message, GET sinon ; variables encodées",
   "steps":"Profil r05/w1.toml avec deux [[notifications.webhook]] : (1) url http://127.0.0.1:52080/a?p=%PROFILENAME%&r=%RUNRESULT%, sans message ; (2) url http://127.0.0.1:52080/b, message '{\"code\":%CODE%,\"profil\":\"%PROFILENAME%\"}', type_contenu application/json ; quand = toujours, pas_manuel = false\nMCP syncrust_executer {\"profil\":\"r05/w1.toml\",\"simulation\":false}\nMCP syncrust_serveurs_test_recus {\"service\":\"http\",\"vider\":true}",
   "att":"Deux requêtes : GET /a?p=w1&r=R%C3%A9ussite et POST /b avec Content-Type application/json et corps {\"code\":0,\"profil\":\"w1\"}. Le JSONL contient deux événements notification reussi true."},
  {"id":"R-31","s":"Webhooks","t":"Échec non bloquant, réessai, redirection refusée",
   "steps":"MCP syncrust_serveurs_test_configurer {\"http\":{\"statut\":500,\"echecs_avant_succes\":1}}\nExécuter w1 ; lire les reçus\nMCP syncrust_serveurs_test_configurer {\"http\":{\"rediriger\":true}}\nExécuter w1\nMCP syncrust_serveurs_test_configurer {\"http\":{\"refuser\":true}}\nExécuter w1",
   "att":"1) chaque webhook reçu deux fois, second succès ; 2) échec « redirection refusée » ; 3) échec de connexion. Dans tous les cas code_retour 0 (inchangé), événements notification reussi false, URL réduite à http://127.0.0.1:52080/…"},
  {"id":"R-32","s":"Webhooks","t":"Jeton et URL secrets",
   "steps":"MCP syncrust_secret_definir {\"nom\":\"jeton-test\",\"utilisateur\":\"x\",\"mot_de_passe\":\"JETON-SECRET-42\"}\nWebhook avec jeton_coffre = \"jeton-test\"\nExécuter ; lire les reçus et le journal",
   "att":"Le récepteur indique Authorization « Bearer ***(15) » ; « JETON-SECRET-42 » n'apparaît ni dans le journal, ni dans le rapport, ni dans les réponses MCP."},
  {"id":"R-33","s":"Webhooks","t":"Confinement MCP",
   "steps":"Webhook vers https://exemple.invalid/x\nMCP syncrust_executer {\"profil\":…}",
   "att":"Refus « destination de notification non autorisée » (avant toute connexion)."},
  {"id":"R-35","s":"E-mail","t":"STARTTLS, authentification, ZIP du journal",
   "steps":"Profil r05/e1.toml avec [notifications.email] compte = \"test\", a = [\"dest@test.invalid\"], quand = \"toujours\", joindre = \"zip\"\nExécuter (réel)\nMCP syncrust_serveurs_test_recus {\"service\":\"smtp\"}\nMCP syncrust_lister_zip {\"chemin\":\"serveurs_test/smtp/pieces/1/<nom>.zip\"}",
   "att":"Un message : chiffre true, authentifie test, objet « SyncRust : e1 : Réussite », partie HTML, pièce jointe ZIP contenant e1_*.jsonl et e1_*.html."},
  {"id":"R-36","s":"E-mail","t":"Jamais de repli en clair ; filtres quand et simulation",
   "steps":"MCP syncrust_serveurs_test_configurer {\"smtp\":{\"sans_starttls\":true}}\nExécuter e1 ; lire les reçus\nRemettre les pannes à zéro ; quand = \"echec\" ; exécuter e1 (réussite) ; puis exécuter en simulation avec quand = \"toujours\"",
   "att":"1) aucun message reçu, événement notification reussi false « STARTTLS non proposé » ; 2) aucun message (réussite et quand = echec) ; 3) aucun message (pas_en_simulation)."},
  {"id":"R-37","s":"E-mail","t":"TLS implicite et mauvais mot de passe",
   "steps":"[smtp.test] port = 52465, securite = \"tls\" ; exécuter e1\nPuis secret test-smtp avec un faux mot de passe ; exécuter",
   "att":"1) message reçu (chiffre true) ; 2) échec d'authentification non bloquant, aucun mot de passe dans le journal."},
  {"id":"R-40","s":"Toasts","t":"XML du toast et appel",
   "steps":"Profil r05/t1.toml avec [notifications.toast] actif = true\nMCP syncrust_notifier_essai {\"profil\":\"r05/t1.toml\",\"canal\":\"toast\"}",
   "att":"XML ToastGeneric avec titre « SyncRust : t1 » échappé ; resultat « affiché » ou « identifiant non inscrit (syncrust notifications enregistrer) » (pas d'erreur interne)."},
  {"id":"R-90","s":"Nettoyage","t":"Suppression des tâches de recette",
   "steps":"MCP syncrust_veille_arreter {}\nMCP syncrust_taches_nettoyer {}\nMCP syncrust_taches {}\nMCP syncrust_serveurs_test_arreter {}",
   "att":"Aucune tâche restante ; le dossier \\SyncRust\\Tests n'existe plus."},
  {"id":"U-01","s":"Utilisateur","t":"Toast réellement affiché",
   "steps":".\\syncrust.exe notifications enregistrer\n.\\syncrust.exe notifications essayer <profil t1> --canal toast",
   "att":"Un toast « SyncRust : t1 » apparaît en bas à droite. (Puis .\\syncrust.exe notifications desenregistrer : la clé est retirée.)"},
  {"id":"U-02","s":"Utilisateur","t":"Raccourci clavier réel",
   "steps":".\\syncrust.exe veille --profils <profil avec Ctrl+Alt+F11>\nAppuyer sur Ctrl+Alt+F11",
   "att":"Le profil s'exécute (journal declencheur raccourci) ; un second appui pendant l'exécution ne lance rien de plus."},
  {"id":"U-03","s":"Utilisateur","t":"Insertion réelle d'une clé USB",
   "steps":"Veille avec un déclencheur peripherique filtrant l'étiquette de la clé\nBrancher la clé (si elle est chiffrée par BitLocker : la déverrouiller)",
   "att":"Une seule exécution après l'insertion (ou après le déverrouillage) ; aucune avec une autre clé."},
  {"id":"U-04","s":"Utilisateur","t":"Tâche « connecté ou non » avec mot de passe Windows",
   "steps":".\\syncrust.exe planifier <profil> --compte mot_de_passe (saisir le mot de passe)\n.\\syncrust.exe taches executer <profil>\n.\\syncrust.exe deplanifier <profil>",
   "att":"Tâche créée (LogonType Password), exécutée avec succès ; le mot de passe n'apparaît nulle part (journal, sortie, XML de la tâche)."},
  {"id":"U-05","s":"Utilisateur","t":"Veille à l'ouverture de session, sans fenêtre de console",
   "steps":".\\syncrust.exe veille installer\nSe déconnecter puis se reconnecter\n.\\syncrust.exe veille etat",
   "att":"Aucune fenêtre de console n'apparaît ; veille etat indique active et les déclencheurs chargés. Puis .\\syncrust.exe veille desinstaller."},
  {"id":"U-06","s":"Utilisateur","t":"Profil planifié depuis une clé USB qui change de lettre",
   "steps":"Planifier un profil depuis la clé (lettre E:), éjecter, rebrancher sous une autre lettre (Gestion des disques)\n.\\syncrust.exe taches",
   "att":"État chemin_obsolete ; .\\syncrust.exe taches reparer remet la tâche à l'état ok avec le nouveau chemin."}
 ]
}
```

Notes pour le Testeur :
- Les étapes « Profil … avec … » s'écrivent avec `syncrust_creer_profil` puis `syncrust_ecrire_fichier` pour les sections v0.5, tant que `syncrust_creer_profil` ne les expose pas toutes. Le lot G expose au moins `planification`, `declencheurs`, `notifications` et `journal` en objets JSON.
- R-05 : l'attendu exact dépend de la date du jour (le journal de l'exécution est le plus récent). Le Testeur le vérifie contre le vrai binaire avant livraison (AGENTS.md §4).
- R-12, R-13, R-15 : `attendre_s` couvre le démarrage de la tâche par le service. Un échec « la tâche n'a pas démarré » se signale avec le dernier résultat brut (code HRESULT).

### 12.5 Ce qui n'est pas prouvable par MCP ni par la CI

Ce sont les tests U-01 à U-06 : affichage réel d'un toast (assistant de concentration, inscription de l'AUMID), raccourci réel, clé USB réelle (BitLocker), mode `mot_de_passe` sur le poste de l'utilisateur, ouverture de session, portabilité de la lettre de lecteur. La logique de chacun est couverte par l'injection d'événements (R-22, R-23) et par la CI (S4U, mot de passe avec un compte local).

### 12.6 Invariants v0.5 (à reporter dans ARCHITECTURE.md par le lot G)

- Jamais deux exécutions simultanées d'un même profil (verrou nommé, pris avant toute action ; occupé = code 3 sans aucune action).
- Une exécution interrompue (durée maximale, annulation) s'arrête entre deux actions : aucun fichier à moitié écrit, état de base non enregistré.
- Le JSONL est écrit au fil de l'eau et porte `v` sur chaque ligne. Les rendus texte (format v0.4) et HTML en dérivent. Le HTML ne charge aucune ressource et n'exécute aucun script.
- La rotation ne supprime que des journaux du profil au nom exact, jamais le journal en cours, jamais à travers un lien.
- Une notification n'est jamais bloquante et ne change pas le code de retour. Aucune variable d'environnement dans un gabarit. Aucun secret au journal (URL réduite, jeton masqué).
- SMTP : jamais de repli en clair après une demande de STARTTLS ; jamais d'authentification sur une connexion en clair.
- Le mot de passe Windows d'une tâche n'est jamais stocké, journalisé ni transmis au MCP.
- SyncRust ne modifie ni ne supprime jamais une tâche sans `<Data>` SyncRust.
- Le MCP ne touche qu'à `\SyncRust\Tests`, et ses tâches s'exécutent sous le confinement du serveur.
- `syncrust-core` n'a aucune dépendance réseau ni de surveillance de fichiers.

---

## 13. Risques

| # | Risque | Effet | Parade |
|---|---|---|---|
| R1 | Droits du Planificateur selon le compte : création de dossier, `HighestAvailable`, droit « ouvrir une session en tant que tâche » pour S4U et `mot_de_passe` chez un utilisateur standard | échec d'enregistrement chez l'utilisateur, invisible en CI (runner administrateur) | P3 (élévation unique avec SDDL, ou repli à la racine) ; messages clairs ; U-04 ; documentation |
| R2 | COM et fils : `CoInitializeEx` par fil, apartments, fenêtre cachée sur son propre fil | blocages ou erreurs `RPC_E_WRONG_THREAD` | un fil dédié au COM du Planificateur ; un fil dédié à la fenêtre et à sa boucle de messages ; canaux vers le moteur |
| R3 | Déclencheur de fichiers qui se relance sur ses propres écritures | boucle d'exécutions | suspension pendant l'exécution + 2 s, exclusions (tmp, `$SRV$`, journaux, état), test R-21 |
| R4 | Notifications de volume doublées ou incomplètes (BitLocker, lecteurs de cartes, volumes sans lettre) | exécution doublée ou manquée | dédoublonnage par numéro de série sur 60 s, attente d'un volume lisible ; volumes sans lettre ignorés en v0.5 |
| R5 | Toasts non affichés sans erreur (AUMID non inscrit, assistant de concentration, session 0) | l'utilisateur croit être prévenu | événement explicite « non affiché » quand c'est détectable ; U-01 ; doc ; e-mail et webhook pour l'essentiel |
| R6 | Portabilité : la tâche porte un chemin absolu | tâches cassées après un changement de lettre | diagnostic `chemin_obsolete`, `taches reparer`, U-06 |
| R7 | Calendrier SyncRust différent de celui de Windows (changement d'heure, `dernier`, répétition) | fausses exécutions manquées | règles explicites, comparaison avec `NextRunTime` en CI, grâce de 12 min |
| R8 | Copie d'un très gros fichier au-delà de `duree_max` | dépassement de la durée | arrêt entre deux actions seulement (documenté) ; filet du Planificateur à +15 min |
| R9 | Changement du format de journal par défaut | outils de l'utilisateur basés sur `.log` cassés | option `texte = true`, `syncrust journal --format texte`, compatibilité de `syncrust_lire_journal` |
| R10 | Fuite de secrets par les webhooks (URL à jeton) ou les e-mails | jeton exposé dans un journal partagé | `url_coffre`, `jeton_coffre`, URL réduite, masquage, R-32 |
| R11 | Mutex `Global\` refusé ou partagé entre utilisateurs | verrou inopérant ou faux « occupé » | `ERROR_ACCESS_DENIED` = occupé (prudent) ; test CI avec deux comptes ; repli `Local\` documenté si `Global\` échoue |
| R12 | +48 paquets (dont `url`, `idna`) | surface d'attaque et compilation | hors du cœur ; `cargo deny` recommandé ; fonctions au plus juste |
| R13 | Veille dans une session sans bureau, ou inactivité mesurée en session 0 | déclencheurs inopérants | la veille refuse de démarrer en session 0 (message) ; inactivité seulement dans la veille |
| R14 | Diversité des serveurs SMTP (AUTH LOGIN seul, taille maximale, 8BITMIME, ports filtrés par l'antivirus) | e-mails non partis | lettre gère PLAIN et LOGIN ; limite de pièce jointe ; erreurs claires ; `syncrust notifications essayer` |
| R15 | Épinglage `rustls =0.23.47` qui bloque ureq (3.5.0) et bientôt lettre | correctifs de sécurité non reçus | désépingler ensemble à rustls 0.24 ou au premier avis ; `cargo deny advisories` |
| R16 | Runner CI sans session interactive | `InteractiveToken` non exécutable en CI | CI : enregistrement et relecture seulement ; exécution prouvée par la recette (R-12) |
| R17 | `syncrustw.exe` sans console : erreurs invisibles | échec silencieux d'une tâche | `data\journaux\lancement_*.jsonl` pour toute erreur avant le journal ; code de retour vu par le Planificateur |

---

## 14. Points ouverts (à trancher par l'Orchestrateur ou l'utilisateur)

1. **P1. Inscription de l'identifiant des toasts (AUMID).**
   - *Recommandation* : commande explicite `syncrust notifications enregistrer` qui écrit une seule clé `HKCU\Software\Classes\AppUserModelId\SyncRust.Portable`, et `desenregistrer` qui la retire. C'est la seule exception, réversible, au principe « pas de registre ».
   - Autres options : un raccourci du menu Démarrer avec AUMID (écriture hors `data\` aussi) ; ou emprunter l'identifiant d'une application système (toast au nom d'un autre programme, déconseillé).
2. **P2. Second exécutable `syncrustw.exe`** (sous-système Windows) pour les tâches et la veille, afin qu'aucune console ne s'ouvre.
   - *Recommandation* : oui. Il est ajouté au zip de release.
   - Autre option : `syncrust.exe` seul ; une console apparaît à chaque exécution planifiée en mode `connecte`.
3. **P3. Dossier `\SyncRust` quand sa création exige des droits administrateur.**
   - *Recommandation* : à la première planification, relance élevée **une fois** pour créer le dossier avec un SDDL qui donne le contrôle à l'utilisateur ; repli possible à la racine avec le préfixe `SyncRust - ` (option `[planificateur] dossier = '\'`).
   - Comportement à vérifier sur un compte standard (U-04).
4. **P4. Rotation.**
   - *Recommandation* : désactivée par défaut (0/0, comme en v0.4 : aucun fichier de l'utilisateur supprimé sans qu'il l'ait demandé) ; N et D combinés (les deux doivent être satisfaits) ; appliquée aussi en simulation (gestion du journal seulement).
   - Autre option : un défaut à 100 journaux.
5. **P5. Échec d'une notification** : événement au journal, **code de retour inchangé** (*recommandé*, sinon une sauvegarde réussie deviendrait « avertissements » à cause d'un webhook).
6. **P6. Code « déjà en cours »** : 3, avec un message distinct (*recommandé* ; la spécification le range parmi les abandons). Autre option : un nouveau code 4.
7. **P7. Insertion de l'`id`** dans le profil par `planifier` (textuelle, en tête, après confirmation ou `--oui`). *Recommandé.* Autre option : identifiant dérivé du chemin, mais il casse au déplacement du profil.
8. **P8. Coffre à mot de passe maître et exécutions sans surveillance** : refus de planifier, ou de surveiller par la veille, un profil qui cite des secrets si le coffre n'est pas en mode fichier-clé (*recommandé*). Autre option : avertir seulement.
9. **P9. Mode `mot_de_passe` par MCP** : refusé (*recommandé*). La CI le couvre avec un compte local jetable, l'utilisateur avec U-04.
10. **P10. SMTP en clair** : `securite = "aucune"` permis seulement sans authentification (relais local). Webhooks : aucune redirection, aucun mandataire de l'environnement (option `proxy_systeme = true` à ajouter si un utilisateur en a besoin).
11. **P11. Exécutions manquées** : signalées par SyncRust ; le rattrapage est confié au Planificateur (`StartWhenAvailable`). Pour la veille interne : au plus un rattrapage. *Recommandé.*
12. **P12. Secrets des webhooks** : `url_coffre` et `jeton_coffre` (*recommandé*). L'URL en clair reste permise pour les services sans jeton.
13. **P13. Comptes SMTP** dans `data\syncrust.toml` seulement, référencés par nom depuis les profils (*recommandé*, pour ne pas répéter le serveur dans chaque profil). Autre option : un serveur aussi dans le profil.
14. **P14. Journal HTML sans script** : filtrage par `<details>` (*recommandé*, CSP stricte). Autre option : un petit script en ligne pour filtrer par niveau (CSP `script-src 'unsafe-inline'`).
15. **P15. Tâches de recette MCP exécutées par `syncrust-mcp.exe --executer`** (même confinement que le serveur) plutôt que par `syncrustw.exe run` (*recommandé* pour la sécurité). Le chemin réel `syncrustw.exe run` est prouvé par la CI et par U-04.
16. **P16. Veille : exécution des profils dans un processus enfant** (`syncrustw.exe run`, *recommandé* : isolation, verrou et notifications identiques à une tâche) plutôt que dans le processus de la veille. Le MCP, lui, exécute dans son processus (confinement).
17. **P17. Volumes sans lettre** (points de montage) et déclencheur « arrêt de la session » : reportés.
18. **P18. Barre des tâches (icône de la veille)** : reportée à la v0.6 (Tauri).

---

## 15. Décisions de l'utilisateur (13/12/2026), rappel

1. Planificateur de tâches Windows (couche B) inclus, plus un résident `syncrust veille` (couche A) avec les déclencheurs périodique, changements de fichiers, insertion de disque ou de clé USB, raccourci clavier global, démarrage ou arrêt de programme. Ouverture de session : tâche planifiée qui lance la veille ou un profil (§5.6).
2. Notifications : toasts Windows, webhooks, e-mail du journal (SMTP). Pas de Pushover.
3. Tests MCP réels du Planificateur : option `--autoriser-planificateur`, coupée par défaut, limitée à `\SyncRust\Tests`, tâches supprimées en fin de recette. Webhooks et e-mail testés contre des récepteurs locaux intégrés (`syncrust-serveurs-test`). Toute la recette passe par MCP, sauf ce qui exige physiquement l'utilisateur, couvert par injection d'événements et par les tests U-xx.
4. Journal : JSON Lines natif (schéma versionné) + page HTML autonome par défaut ; journal texte en option ; rotation ; `syncrust_lire_journal` adapté.

## 16. Observations

- **À reporter dans AGENTS.md** (lot G) : workspace à 7 crates (`syncrust-planif`, `syncrust-notif`) ; option MCP `--autoriser-planificateur` ; deux exécutables dans l'artefact.
- **À reporter dans le README** (lot G) : planification (couches A et B), `[planification]`, `[[declencheurs]]`, `[notifications.*]`, `[journal]`, `data\syncrust.toml`, codes de sortie, sous-commandes `planifier`, `deplanifier`, `taches`, `veille`, `journal`, `notifications`, limites connues (toasts hors session, volumes sans lettre).
- **Pour la mémoire de l'Orchestrateur** (constaté dans cette session, pas dit par l'utilisateur) :
  - ureq ≥ 3.6 et notify ≥ 9 sont incompatibles avec les contraintes actuelles (`rustls =0.23.47`, MSRV 1.89) ;
  - la cible Windows ne s'installe pas dans le conteneur ;
  - l'essai `/tmp/ws_v05` a été supprimé.

## Décision de l'utilisateur (13/12/2026)

- **P1 — accepté** : SyncRust peut inscrire l'identifiant d'application des toasts (AUMID) sous `HKCU`, **uniquement** quand l'utilisateur lance la commande dédiée (et le retirer par la commande inverse). Aucune écriture dans le registre à un autre moment, ni sous `HKLM`. Les autres points ouverts suivent les recommandations du plan.
