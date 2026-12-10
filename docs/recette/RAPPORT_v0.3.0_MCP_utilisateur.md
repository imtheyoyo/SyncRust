# Recette v0.3.0 réduite (26 tests) — passe MCP, serveur élevé (08/12/2026)

Exécutable : `syncrust-mcp` 0.3.0 (réponse de `syncrust_version`, `racine = "."`). Tests joués sous `r03u/…` (dossier de test) et dans le partage de test (`r21u`, `r22u`). Fichiers relus hors MCP depuis une VM Linux (contenus, dates, nombre de liens physiques) ; la VM ne voit ni les ACL ni les attributs Windows. Rapport précédent : `RAPPORT_v0.3.0_MCP.md`.

**Résultat : 7 OK, 0 ÉCHEC, 7 PARTIEL, 0 NON ÉLEVÉ, 12 UTILISATEUR** (26 tests). L'écart 1 (liens symboliques à cible relative créés avec « / ») est corrigé par 97d1e7c et revérifié ; R-03, R-04, R-06 et R-12 rejoués le 08/12/2026 sous `r03u/v2`.

## Environnement constaté

| Constat | Preuve |
|---|---|
| Serveur **élevé** | Profil `vss = "toujours"` en exécution réelle : « Instantané VSS créé pour le volume … », `lus_depuis_instantane = 2` (plus de « VSS indisponible : élévation requise »). Profil `elevation = "jamais"` refusé : « le profil exige un processus non élevé ». |
| Liens symboliques permis | Création de `symbolique_fichier` et `symbolique_dossier` : OK. |
| `--autoriser-vss` | Profils `si_verrouille` et `toujours` acceptés et exécutés. |
| `--racine-reseau` = partage de test | Connexion et copie vers `\\127.0.0.1\sr_test` avec le secret `partage-test` du coffre. |
| Verrous réels | `verrou_reel = true`. |
| Réponses MCP sans chemin absolu | Vérifié sur `ecrire_fichier`, `creer_profil`, `executer` (champs `journal` et `rapport.journal`), `plan`, `lire_journal`, `lister` (cible de jonction), `lister_zip` et `verrouiller` (erreurs), erreurs de profil (« le dossier de gauche n'existe pas : r03u/r36/absent ») : tout est relatif à la racine. Les fichiers écrits sur disque (`p.toml`, journaux `.log`) gardent en revanche le chemin absolu `\\?\…` ; `syncrust_lire_journal` le relativise. |

Le mot de passe du compte de test n'a servi qu'à un test préalable (le secret `partage-test` existait déjà : non redéfini). Recherche après coup (UTF-8 et UTF-16, début du mot de passe) dans tout `r03u` et `data` : aucune occurrence. Aucune réponse MCP ne l'a renvoyé.

## Résultats

| ID | Titre | Statut | Note |
|---|---|---|---|
| R-00 | Préparer la session PowerShell | UTILISATEUR | PowerShell |
| R-01 | Créer des liens et les lister | OK | `lf` (symbolique fichier), `ld` (symbolique dossier), `jonc`, `dur.txt` créés, réponses en chemins relatifs ; refus : « un lien physique exige un fichier ordinaire existant », « r03u/r01/g/lf existe déjà », « type attendu : symbolique_fichier, symbolique_dossier, jonction ou physique ». `syncrust_lister` : natures `symbolique_fichier`, `symbolique_dossier`, `jonction` (cible `r03u/r01/g/dos`, relative à la racine), `dur.txt` avec `lien = null`. `stat` : 2 liens pour `a.txt` et `dur.txt` (remplace `fsutil hardlink list`) |
| R-02 | Liens ignorés par défaut | OK | Avec `lf`, `ld`, `jonc` : plan = `a.txt`, `dos`, `dos/f.txt`, aucun avertissement ; exécution code 0, `liens_copies = 0` ; `d` ne contient ni `lf`, ni `ld`, ni `jonc` |
| R-03 | `liens = suivre`, cycles, refus en synchro | OK | Rejoué tel qu'écrit (cibles `../ext`, `../ext/x.txt`, `..`) sous `r03u/v2/r03`, après correction 97d1e7c : plan = copies de `a.txt`, `ld/x.txt`, `ld/sous/y.txt`, `lf`, `sous/z.txt` et avertissement « lien ignoré : sous/boucle (cycle : la cible est un ancêtre du dossier en cours) » ; exécution code 0 (5 copies, 3 dossiers) ; dans `d`, `ld` et `lf` ont `lien = null`, `ld/x.txt` = « x », `ld/sous/y.txt` = « y », `lf` = « x » (relu hors MCP), `sous/boucle` absent ; second plan sans action ; profil synchro refusé à la création : « liens = suivre est incompatible avec le mode synchro » |
| R-04 | `liens = copier_lien` | OK | Rejoué tel qu'écrit (`relatif` → `dos/f.txt`, `jonc` → `dos`) sous `r03u/v2/r04` : plan `copier_lien_g_vers_d` pour `relatif` et `jonc` ; simulation `liens_copies = 2`, `d` absent ; réel code 0, `liens_copies = 2` ; dans `d`, `relatif` est un lien symbolique vers `dos\f.txt` (cible relative conservée, normalisée en `\`), `jonc` est une jonction vers `r03u/v2/r04/d/dos` (réécrite) ; plan suivant vide ; variante `corriger_cible = false` : cible de `jonc` dans `d2` = `r03u/v2/r04/g/dos` |
| R-05 | Lien sortant de la racine | PARTIEL | Refusés par le moteur, aucun lien créé : `l1` (symbolique dossier `../../../..`), `l2` (jonction `C:\Windows`), `l3` (physique `../../../../secret.txt`), message « la cible du lien sort du dossier racine de test : … ». `../hors.lnk` fait par l'orchestrateur (refusé). Reste : jonction sortante, plan avec avertissement « sortie »/« confinement », exécution, nettoyage (PowerShell) |
| R-06 | Miroir : lien orphelin supprimé seul | OK | Rejoué tel qu'écrit (`../ext`, `../ext/x.txt`, liens symboliques) sous `r03u/v2/r06` : plan `supprimer_d` pour `orphelin_dossier` et `orphelin_fichier` ; simulation `suppressions = 2`, liens toujours listés (cibles `..\ext`, `..\ext\x.txt`) ; réel code 0, `suppressions = 2`, `d` ne contient plus que `a.txt` ; `r03u/v2/r06/ext/x.txt` existe (taille 1, « x » relu hors MCP) |
| R-09 | Définir la DACL | UTILISATEUR | Partie MCP déjà OK (v0.3.0 précédent) ; reste `icacls` |
| R-11 | Propriétaire, groupe, SACL (élevé) | OK | Profil `p2` (copier, propriétaire, groupe, dacl, sacl) : 2 copies, `avertissements` vide, code 0, aucune erreur (la passe non élevée donnait un avertissement et code 1). Propriétaire (`ADMINISTRATEURS`), groupe et empreinte de `d2/a.txt` identiques à `g/a.txt`. Variante DACL protégée sur `g/b.txt` puis `securite.comparer = true` : `securites_copiees = 1`, `d2/b.txt` reçoit la DACL protégée (empreinte identique). Limite : source et copie sont toutes deux créées par le processus élevé, donc la copie du propriétaire ne se distingue pas du propriétaire par défaut ; seul l'absence d'avertissement prouve que le privilège était disponible |
| R-12 | Attributs Windows par MCP | PARTIEL | Rejoué sous `r03u/v2/r12` : `definir_attributs` (lecture seule, cache, temporaire) → `noms = [lecture_seule, cache, archive, temporaire]`, identiques dans `syncrust_lister` ; retrait → `[archive]` ; lien symbolique `lf` (cible `f.txt`) : `definir_attributs {cache}` → `[cache, archive]`, `syncrust_lister` : `lf` caché, `f.txt` sans `cache` (seul le lien est modifié). Reste : `Get-Item -Force` (PowerShell, interdit ici). L'appel `../x` n'a pas été envoyé (bloqué par le garde-fou de la session, non retenté) |
| R-15 | VSS `si_verrouille` (élevé) | PARTIEL | `v.txt` verrouillé en exclusif 60 s : exécution code 0, journal « Instantané VSS créé pour le volume … », `lus_depuis_instantane = 1`, `d/v.txt` copié (7 octets) avec mtime 1700000000. Reste : compte `Win32_ShadowCopy` avant/après. Le point « message VSS donnant la vraie raison » ne peut pas se vérifier avec un serveur élevé (il ne se produit que si la création de l'instantané échoue) |
| R-16 | VSS `toujours` (élevé) | PARTIEL | Simulation : « Simulation : aucun instantané VSS n'est créé », 2 copies prévues, `d` absent. Réel : « Instantané VSS créé », `lus_depuis_instantane = 2`, `d/a.txt` et `d/b.txt` copiés, code 0. Reste : compte d'instantanés (PowerShell). La variante non élevée (avertissement dans `rapport.avertissements`, code 1) ne peut pas se jouer avec ce serveur élevé : à refaire avec un serveur non élevé |
| R-17 | Lecture de sauvegarde d'un fichier interdit | UTILISATEUR | `icacls /deny` (PowerShell) obligatoire. Serveur élevé : profil `lecture_sauvegarde = true` sur un fichier lisible : copie, code 0, aucun avertissement |
| R-18 | Relance avec invite UAC | UTILISATEUR | CLI, UAC |
| R-21 | Partage UNC avec identifiants du coffre | PARTIEL | Secret `partage-test` présent (listé par son nom) ; exécution vers `\\127.0.0.1\sr_test\r21u` : 1 copie, code 0, journal « Réseau : connecté à \\127.0.0.1\sr_test (utilisateur sr_test) », sans mot de passe. Contenu relu par un second profil lisant le partage (« alpha-u »). Seconde exécution : 0 copie. Reste : `Get-Content` du dossier partagé et `net use` |
| R-22 | Mauvais mot de passe | PARTIEL | Erreur « Erreur réseau : connexion à \\127.0.0.1\sr_test impossible, avec l'identifiant « sr_test » : identifiants refusés par le serveur (nom d'utilisateur ou mot de passe incorrect) [code 1326] » ; journal d'échec (« Fin (échec) ») sans le mot de passe ; `r22u` absent du partage (relu par un profil). Reste : `net use` |
| R-23 | Secret introuvable | PARTIEL | Plan et exécution : « Secret : secret « inexistant » introuvable dans le coffre » ; programme « avant » non exécuté (pas de `temoin.txt`), rien copié. Reste : `net use` et `Test-Path` du partage |
| R-24 | Coffre portable | UTILISATEUR | CLI |
| R-25 | Mot de passe maître | UTILISATEUR | CLI |
| R-26 | `%LABEL%` et `%SERIAL%` | UTILISATEUR | CLI, diskpart |
| R-27 | Deux volumes de même étiquette | UTILISATEUR | CLI, diskpart |
| R-32 | Archive étrangère jamais remplacée | UTILISATEUR | `Compress-Archive` obligatoire (le MCP ne peut pas écrire un ZIP binaire). Le cas fichier texte nommé `.zip` était déjà OK. Dans le code, le refus `unique` d'un vrai ZIP sans marqueur cite « n'a pas le marqueur SyncRust « archive unique » » |
| R-34 | Ouverture avec 7-Zip | UTILISATEUR | 7-Zip |
| R-35 | `syncrust_supprimer` ne suit pas un lien | OK | `d/lien` (symbolique dossier vers `..\g`) et `d/lien_fichier` (symbolique fichier vers `..\g\f.txt`) supprimés seuls ; `g/f.txt` existe (taille 1), `d/tmp.txt` intact. Refus de `.` (racine intacte) : fait par l'orchestrateur |
| R-40 | Serveur sans options | UTILISATEUR | Second serveur et lancements PowerShell |
| R-44 | Nettoyage | UTILISATEUR | PowerShell administrateur |

## Points nouveaux (corrections récentes)

| Point | Résultat |
|---|---|
| R-15 : message VSS = vraie raison | Non vérifiable avec un serveur élevé (aucun échec de création d'instantané) ; à refaire avec un serveur non élevé |
| R-16 : non élevé, avertissement aussi dans `rapport.avertissements`, code 1 | Non vérifiable (serveur élevé) ; élevé : instantané créé (journal), `rapport.avertissements` vide, code 0 : conforme. Libération de l'instantané : seul le compte `Win32_ShadowCopy` le prouve (UTILISATEUR) ; indice : deux exécutions VSS successives réussies |
| Secret introuvable ne crée pas `d` (R-33-like) | OK : profil `unique` + AES-256 avec le secret `inexistant` : erreur « secret « inexistant » introuvable dans le coffre », `r03u/r33` ne contient que `g`, `journaux` et le profil, pas de `d` (corrige l'écart 2 du rapport précédent) |
| Réponses MCP sans chemin absolu | OK sur les outils et erreurs essayés (tableau Environnement). Non vérifié : `definir_attributs ../x` (écart 3 précédent), appel bloqué par le garde-fou |
| Partage déjà connecté sous un autre utilisateur | Non testable par MCP : deux exécutions lancées en parallèle sont sérialisées par le serveur (la connexion de la première est fermée avant la seconde). À faire avec `net use` (UTILISATEUR) |
| R-19 variante élevée (hors périmètre) | OK : « Profil invalide : le profil exige un processus non élevé (elevation = "jamais") : relancez sans les droits d'administrateur » |

## Écarts

### Défaut du moteur

1. **Corrigé par 97d1e7c, revérifié (08/12/2026) : lien symbolique à cible relative en « / » pendant sous Windows (R-03, aussi R-04 et R-06 tels qu'écrits).** Revérification : R-03, R-04, R-06 et R-12 rejoués par MCP tels qu'écrits (cibles avec « / ») : liens suivis, copiés et supprimés correctement ; `syncrust_lister` montre les cibles normalisées en `\`. Description initiale du défaut : `syncrust_creer_lien` (`crates/syncrust-core/src/liens_win.rs`, `creer_lien` : `symlink_dir(cible, …)` / `symlink_file(cible, …)`) écrit la cible telle quelle. Une cible relative avec `/` (`../ext`, `dos/f.txt`) donne un lien que Windows ne résout pas, alors que la VM Linux le résout. Conséquence : avec `liens = suivre`, le plan avertit « lien ignoré : ld (cible introuvable ou illisible) » et ne copie ni `ld/…` ni `lf` ; la recette R-03 telle qu'écrite échoue. Avec `..\ext` : tout fonctionne. Même risque pour `copier_lien` (la cible de `relatif` est recopiée avec `/`). Correction suggérée : remplacer `/` par `\` dans les cibles relatives avant `symlink_*` (outil MCP et recréation des liens copiés). À défaut, corriger les tests R-03, R-04, R-06, R-12, R-35 (`..\ext`).

### Observations

2. **Plan et exécution divergent quand le dossier de gauche est absent.** `syncrust_plan` d'un profil dont `gauche` n'existe pas renvoie un plan vide sans avertissement ; `syncrust_executer` refuse (« le dossier de gauche n'existe pas : … »). Mineur.
3. **Propriétaire et groupe non distinguables sous élévation (R-11)** : voir la note R-11. Pour le prouver, comparer avec un fichier dont le propriétaire diffère (CLI, par l'utilisateur).
4. **Programme « avant » (R-23)** : le profil utilise un chemin relatif à la racine pour `temoin.txt` (le répertoire courant du programme n'est pas garanti). Le refus du secret empêche de toute façon son exécution.
5. **Fichiers `.toml` et `.log` sur disque** contiennent le chemin absolu (`\\?\…`) ; les réponses MCP sont relatives. Comportement attendu, signalé pour mémoire.
6. **Restes de la passe** : `r03u/r03` (liens pendants), `r03u/r03b`, partage `\\127.0.0.1\sr_test\r21u` et `r22u` (absent) : à nettoyer avec le reste.

## Résultats du 10/12/2026 (page « reste à tester », 24 tests)

Exécutables de la CI du commit `0ff249d`. Serveur MCP élevé sauf mention.

| ID | Statut | Note |
|---|---|---|
| R-00 | OK | Session PowerShell, versions 0.3.0 |
| R-45 | OK | `syncrust_creer_profil` signale `liens.traitement` (la clé n'est pas écrite dans le profil normalisé) ; profil écrit à la main avec `exclusion` et `liens.traitement` : avertissements au plan et au journal, code 0 |
| R-46 | OK | Plan et exécution : « le dossier de gauche n'existe pas : r03z/r46/absent », aucun dossier créé |
| R-09 | OK | `icacls` : utilisateur courant (F), Utilisateurs (R), sans héritage |
| R-12 | OK | `ReadOnly, Hidden, Archive, Temporary` |
| R-05 | OK | Jonction sortante : « lien ignoré : sortie (la cible sort du dossier de confinement) », seul `a.txt` copié |
| R-17 | OK | Élevé : copié avec le privilège de sauvegarde (flux alternatifs non copiés) |
| R-17b | OK | Non élevé : « privilège de sauvegarde absent (processus non élevé) », accès refusé, code 2 |
| R-32 | OK | `faux.zip` jamais remplacé (code 2), étrangers ignorés ; `unique` vers `p2.zip` refusé (« marqueur ») ; empreintes identiques avant et après |
| R-21, R-22, R-23 | OK | Contenu « alpha » sur le partage ; erreur 1326 sans mot de passe ; secret introuvable avant toute action ; aucune connexion restante |
| R-15, R-16 | OK | Instantané VSS créé, lu depuis l'instantané (1 puis 2 fichiers), aucun en simulation ; `vssadmin` : 0 avant et après (`Win32_ShadowCopy` indisponible sur ce poste) |
| R-15b | OK | Non élevé : `si_verrouille` et verrou → « (VSS : VSS indisponible : élévation requise) » ; `toujours` → avertissement au rapport, code 1 ; `si_verrouille` sans verrou → code 0 |
| R-40 | OK | Serveur sans options : réseau, VSS et programmes refusés avec l'option à activer ; `vss = non` et essais acceptés ; `--racine-reseau` invalide ou sans valeur : code 2 |
| R-47 | OK après correctif | **Défaut trouvé** : une connexion sans lettre ouverte par `net use` n'était pas détectée et a été refermée lors d'un premier essai. Corrigé (énumération WNet et `NetUseGetInfo`, jamais de fermeture d'une connexion préexistante), test CI réel avec deux comptes. Revérifié en ligne de commande : « déjà connecté sous un autre utilisateur (« <poste>\<utilisateur> ») », code 2, connexion conservée. Non vérifiable par MCP : le serveur lancé par l'application tourne dans une autre session Windows et ne voit aucune connexion de l'utilisateur |
| R-18 | OK | Invite UAC acceptée, refusée, puis `--sans-elevation` |
| R-24 | OK | Coffre portable : exécutable et `data\` copiés ailleurs → code 0 ; sans `coffre.cle` → erreur claire |
| R-25 | OK | Mot de passe maître : exécution code 0 ; mauvais mot de passe et absence de variable → code 2 ; `coffre-maitre.toml` sans valeur en clair |
| R-26 | OK | `%LABEL=SR_TEST_A%` et `%SERIAL=…%` (minuscules, sans tiret) → bon volume |
| R-27 | OK | Deux volumes de même étiquette → refus code 2 ; `%IGNORE_ERR%` → un seul volume |
| R-34 | OK | 7-Zip : dates d'origine des fichiers, AES « Everything is Ok », mauvais mot de passe « Wrong password » (le dossier `sous` porte la date de création de l'archive) |
| R-44 | OK | Partage, compte, disques virtuels et fichiers temporaires supprimés ; dossiers r03, r03u, r03z et secrets de test supprimés ; seul instantané restant : point de restauration Windows (ClientAccessibleWriters) |

Écarts mineurs : message VSS répété au journal en R-15b a) ; conseil « utilisez l'adresse IP » alors que le chemin en est déjà une (corrigé : on propose alors le nom de la machine).

## Mise à jour du 09/12/2026 : ce qu'il reste à tester

La page `RECETTE_v0.3.0-utilisateur.html` a été refaite : elle ne contient plus que les 24 tests restants, **autonomes** (dossier `r03z\rNN` de la racine de test, ou `%TEMP%\recette03` pour la ligne de commande), avec pour chaque test les étapes numérotées ▶ « VOUS » (PowerShell, une étape à la fois) et « Claude » (phrase à dire à Claude, qui exécute les appels MCP).

| Section | Tests | Qui |
|---|---|---|
| 1. Préparation | R-00 (session PowerShell, nouveaux exécutables, redémarrage de Claude) | Vous |
| 2. Vérifications par Claude seul | R-45 champ de profil inconnu, R-46 plan avec dossier source absent (correctifs du 08/12) | Claude |
| 3. Confirmer par PowerShell | R-09 `icacls`, R-12 `Get-Item` | Claude puis vous |
| 4. Préparation par vous, puis MCP | R-05 jonction sortante, R-17 lecture de sauvegarde (élevé), R-32 vrai ZIP étranger, R-21 à R-23 partage (`Get-Content`, `Test-Path`, `net use`), R-47 partage déjà connecté sous un autre utilisateur | Vous et Claude |
| 5. VSS (serveur élevé) | R-15, R-16 : nombre d'instantanés avant/après | Vous et Claude |
| 6. Serveur NON élevé | R-15b message VSS et code 1, R-17b refus sans privilège, R-40 serveur sans options | Vous et Claude |
| 7. Ligne de commande | R-18 UAC, R-24 coffre portable, R-25 mot de passe maître, R-26/R-27 volumes (diskpart, administrateur), R-34 7-Zip | Vous |
| 8. Nettoyage | R-44 | Claude puis vous |

Ordre conseillé : sections 1 à 5 avec le serveur actuel (élevé), puis 6 (Claude relancé sans droits administrateur), 7 à tout moment, 8 en dernier. Les commandes détaillées sont dans la page ; la section « Reste à faire par l'utilisateur » ci-dessous est conservée pour l'historique.

## Reste à faire par l'utilisateur

Dans une session PowerShell (R-00) ; `<dossier de test>` = dossier racine du serveur MCP, `<partage>` = dossier local du partage `sr_test`.

- **R-05** (jonction sortante, puis nettoyage) :
  ```powershell
  $HORS = "$env:TEMP\recette03_hors"; New-Item -ItemType Directory $HORS -Force | Out-Null; Set-Content "$HORS\secret.txt" "secret"
  New-Item -ItemType Junction -Path "<dossier de test>\r03u\r05\g\sortie" -Target $HORS
  ```
  puis MCP : `syncrust_creer_profil {"profil":"r03u/r05/p.toml","gauche":"r03u/r05/g","droite":"r03u/r05/d","mode":"sauvegarde","options":{"liens":{"dossiers":"suivre"}}}`, `syncrust_plan`, `syncrust_executer {"simulation":false}`, `syncrust_lister {"dossier":"r03u/r05/d"}` (avertissement « sortie »/« confinement », pas de « secret »), puis :
  ```powershell
  Remove-Item "<dossier de test>\r03u\r05\g\sortie" -Force; Remove-Item $HORS -Recurse -Force
  ```
- **R-09** : `icacls "<dossier de test>\r03\r09\f.txt"` après le premier `definir_securite` (Utilisateurs en (R), utilisateur courant en (F), plus d'héritage).
- **R-12** (reste seul `Get-Item` ; `../x` non envoyé) : `(Get-Item -Force "<dossier de test>\r03\r12\f.txt").Attributes` juste après la pose des attributs (ReadOnly, Hidden, Archive, Temporary).
- **R-15 / R-16** : encadrer l'exécution réelle par `(Get-CimInstance Win32_ShadowCopy | Measure-Object).Count` (avant, après : valeurs égales). Puis, avec un serveur MCP **non élevé** : refaire R-16 (`vss = "toujours"` : « VSS indisponible : élévation requise » dans le journal **et** `rapport.avertissements`, code 1 ; `si_verrouille` : journal seul, code 0) et R-15 (message d'erreur citant la vraie cause, plus « les instantanés VSS ne sont pas activés »).
- **R-17** : `icacls "<dossier de test>\r03u\r17\g\secret.txt" /deny "*S-1-1-0:(RD,REA,RA,RC)"`, `syncrust_executer {"profil":"r03u/r17/p.toml","simulation":false}` (serveur élevé : copié, « lecture avec le privilège de sauvegarde »), refaire avec un serveur non élevé (accès refusé et « privilège de sauvegarde absent »), puis `icacls "…\secret.txt" /remove:d "*S-1-1-0"`.
- **R-21 / R-22 / R-23** : `Get-Content <partage>\r21u\a.txt` (« alpha-u »), `Test-Path <partage>\r22u` et `Test-Path <partage>\r23u` (faux), `net use` après chaque exécution (aucune connexion vers `\\127.0.0.1\sr_test`).
- **Partage déjà connecté sous un autre utilisateur** : `net use \\127.0.0.1\sr_test /user:<autre compte>`, puis `syncrust_executer {"profil":"r03u/r21/p.toml","simulation":false}` : erreur claire attendue (et la connexion existante conservée) ; nettoyer avec `net use \\127.0.0.1\sr_test /delete`.
- **R-32** : créer le vrai ZIP étranger :
  ```powershell
  Set-Content "$env:TEMP\perso.txt" "archive de l'utilisateur"; Compress-Archive "$env:TEMP\perso.txt" "<dossier de test>\r03u\r32\d\faux.zip"; Copy-Item "<dossier de test>\r03u\r32\d\faux.zip" "<dossier de test>\r03u\r32\d\p2.zip"
  ```
  puis jouer les étapes MCP du test (profils `par_fichier` puis `unique`), vérifier que le refus `unique` cite le « marqueur » et `Get-FileHash "<dossier de test>\r03u\r32\d\faux.zip", "<dossier de test>\r03u\r32\d\p2.zip"` (empreintes identiques avant et après).
- **Tests CLI ou manuels** : R-00, R-18 (UAC), R-24, R-25 (coffre portable, mot de passe maître), R-26, R-27 (disques virtuels, diskpart administrateur), R-34 (7-Zip), R-40 (second serveur `--racine` seul, plus `.\syncrust-mcp.exe --racine "$env:TEMP\mcp_x" --racine-reseau C:\x` et sans valeur : code 2), R-44 (nettoyage).
- **Nettoyage** : dossier `r03u` (MCP : `syncrust_supprimer {"chemin":"r03u"}`), dossiers `r21u` (et `r22u`, `r23u` s'ils existent) du partage, secrets de test du coffre (`partage-test`, `partage-faux`, `zip-secret`, `zip-autre`), puis R-44.
