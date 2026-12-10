# Rapport de recette v0.3.0 — exécutée par MCP sous Windows (08/12/2026)

Exécutable : `syncrust-mcp.exe` 0.3.0 (réponse de `syncrust_version`), dossier racine `<racine>` (= `_tests`), sous-dossier `r03`. Dates fixées (mtime Unix) quand le test l'exige. Contenus relus hors MCP, sur disque, depuis une VM Linux qui voit les fichiers mais ni les ACL ni les attributs Windows ; les jonctions y apparaissent comme des liens illisibles, les liens physiques par leur nombre de liens (`stat`).

**Résultat : 18 OK, 14 PARTIEL, 3 NON ÉLEVÉ, 10 UTILISATEUR, 0 ÉCHEC, 0 OPTION ABSENTE** (45 entrées R-00 à R-44). Aucun défaut bloquant du moteur ; quelques écarts mineurs (voir « Écarts »).

## Environnement constaté

Déduit des réponses du serveur, sans rien lancer d'autre :

| Constat | Preuve |
|---|---|
| `--autoriser-programmes` présent | profil avec `programme_avant` accepté (R-19, R-23) ; `cmd` exécuté (R-37) |
| `--autoriser-vss` présent | profils `vss = "si_verrouille"` et `"toujours"` acceptés à la création (R-15, R-16) |
| `--racine-reseau` = le partage de test présent | connexion au partage réussie avec le coffre (R-21) ; autres partages refusés (R-39) |
| Serveur **non élevé** | « VSS indisponible : élévation requise » (R-15, R-16) ; « privilèges insuffisants, composants non copiés : propriétaire, groupe, SACL » (R-11) ; « le profil exige un processus élevé » (R-19) |
| Liens symboliques **non permis** (ni élevé ni mode développeur) | « privilège de création de liens symboliques absent (exécutez en administrateur ou activez le mode développeur) » ; jonctions et liens physiques fonctionnent |
| Verrous réels | `verrou_reel = true` (R-13, R-14, R-43) |

Le mot de passe du compte de test n'a été transmis qu'à `syncrust_secret_definir`. Recherche après coup (UTF-8 et UTF-16) de ce mot de passe et des autres mots de passe de test dans tout `r03` et `data` : aucune occurrence. Aucune réponse MCP ne l'a renvoyé. Aucun SID `S-1-5-21…` ni nom d'utilisateur dans les réponses ou journaux.

Deux appels ont été refusés par le garde-fou de la session avant d'atteindre le serveur (écriture hors de `r03`, suppression de la racine) : voir R-05 et R-35.

## Résultats

| ID | Titre | Statut | Note |
|---|---|---|---|
| R-00 | Préparation de la session PowerShell | UTILISATEUR | PowerShell ; sans objet par MCP |
| R-01 | Créer des liens et les lister | PARTIEL | Jonction et lien physique créés (réponses en chemins relatifs), refus clairs : « un lien physique exige un fichier ordinaire existant », « … existe déjà », « type attendu : symbolique_fichier, … ». Liste : jonction avec `lien.nature = jonction` et cible absolue, `dur.txt` avec `lien = null`, rien suivi. `stat` donne 2 liens pour `a.txt` et `dur.txt` (remplace `fsutil`). Les trois liens symboliques : NON ÉLEVÉ |
| R-02 | Liens ignorés par défaut | PARTIEL | Avec une jonction : plan = `a.txt`, `dos`, `dos/f.txt`, aucun avertissement, `liens_copies` 0, la jonction est absente de `d`. Liens symboliques non testés (non élevé) |
| R-03 | `liens = suivre`, cycles, refus en synchro | PARTIEL | Avec des jonctions (`ld`, `sous/boucle`) : copies de `ld/x.txt`, `ld/sous/y.txt`, `sous/z.txt`, avertissement « lien ignoré : sous/boucle (cycle : la cible est un ancêtre du dossier en cours) », éléments réels (`lien = null`) à destination, second plan vide. Refus : « liens = suivre est incompatible avec le mode synchro ». Symbolique fichier `lf` non testé |
| R-04 | `liens = copier_lien` | PARTIEL | Avec une jonction : plan `copier_lien_g_vers_d`, simulation `liens_copies = 1` sans rien écrire, réel code 0, cible réécrite vers `…\r04\d\dos`, plan suivant vide ; variante `corriger_cible = false` : cible restée `…\g\dos`. Lien symbolique relatif non testé |
| R-05 | Lien sortant de la racine | PARTIEL | Trois créations refusées par le moteur (« la cible du lien sort du dossier racine de test : … ») : `../../../..`, `C:\Windows` (jonction), cible physique hors racine. La création de `../hors.lnk` a été bloquée par le garde-fou de la session (écriture hors `r03`) : non exécutée. Étape PowerShell (jonction sortante, nettoyage) non faite : l'avertissement « sortie »/« confinement » n'a pas été vérifié |
| R-06 | Miroir : lien orphelin supprimé seul | PARTIEL | Jonction orpheline : `supprimer_d` au plan, simulation sans suppression, réel `suppressions = 1`, jonction disparue, `r06/ext/x.txt` intact. Symbolique fichier orphelin non testé |
| R-07 | Liens physiques à destination | OK | Plan `liens_physiques = [["a.txt","b.txt"]]`, simulation sans rien écrire, réel `liens_physiques_crees = 1`, journal « lien physique créé : b.txt -> a.txt », second plan vide ; variante sans option : fichiers séparés. Vérifié par `stat` (2 liens pour `d/a.txt` et `d/b.txt`, 1 pour `seul.txt` et pour `d2/*`) à la place de `fsutil` |
| R-08 | Lire la sécurité NTFS | OK | Chemin relatif, alias (`UTILISATEUR_COURANT`, `ADMINISTRATEURS`, `SYSTEM`, `UTILISATEURS`…), `dacl_protegee = false`, empreinte de 16 hexadécimaux identique aux deux lectures ; `../x` refusé |
| R-09 | Définir la DACL | PARTIEL | `{"aces":2,"protegee":true}` ; lecture : `dacl_protegee = true`, ACE `A` pour `UTILISATEURS` (lecture) et `UTILISATEUR_COURANT` (contrôle total) ; second appel : ACE `D` pour `UTILISATEURS` avec toujours l'ACE de l'utilisateur courant ; `../x` refusé. `icacls` non lancé |
| R-10 | Copie de la DACL, comparaison seule | OK | 1re exécution : copie, DACL identique. Après modification de la seule source : plan = une action `copier_securite_g_vers_d`. Simulation : DACL de `d` inchangée. Réel : `securites_copiees = 1`, `copies = 0`, DACL identiques (protégées des deux côtés), plan final vide |
| R-11 | Propriétaire, groupe, SACL | PARTIEL | Passe non élevée : 2 copies, DACL copiée, UN avertissement « sécurité NTFS : privilèges insuffisants, composants non copiés : propriétaire, groupe, SACL … », code 1, aucune erreur. Passe élevée : NON ÉLEVÉ |
| R-12 | Attributs Windows par MCP | PARTIEL | `lecture_seule`, `cache`, `archive`, `temporaire` posés puis retirés, listés à l'identique ; `../x` refusé. Lien : vérifié sur une jonction (seul le lien reçoit `cache`, la cible non), pas sur un lien symbolique. `Get-Item` non lancé |
| R-13 | Réessais pendant un verrou | OK | Verrou 3 s : copie réussie, `reessais = 2`, journal « nouvelle tentative 1/3 » et « 2/3 », code 0 |
| R-14 | Échec après les réessais | OK | « fichier verrouillé après 2 tentative(s) », code 2 ; `d/v.txt` contient « ancien », 6 octets, date d'origine ; aucun `.syncrust.tmp` |
| R-15 | VSS `si_verrouille` | NON ÉLEVÉ | Exécution : « VSS indisponible : élévation requise » puis erreur « fichier verrouillé après 1 tentative(s) (VSS : les instantanés VSS ne sont pas activés) », code 2. Voir écart 1 (message trompeur) |
| R-16 | VSS `toujours` | NON ÉLEVÉ | Simulation conforme : « aucun instantané VSS n'est créé », 2 copies prévues, rien écrit. Réel : avertissement « VSS indisponible : élévation requise », lecture directe, code 0, `lus_depuis_instantane = 0` |
| R-17 | Lecture de sauvegarde | NON ÉLEVÉ | Le refus de lecture exige une ACE `deny` effective contre l'utilisateur courant (`icacls /deny`) : impossible par MCP, `syncrust_definir_securite` ajoute toujours un contrôle total en tête. Seul le profil `lecture_sauvegarde = true` a été accepté et exécuté sur un fichier lisible (copie, code 0, aucun avertissement) |
| R-18 | Relance avec invite UAC | UTILISATEUR | CLI, invite UAC |
| R-19 | MCP avec élévation requise | OK | Serveur non élevé : « Élévation requise : le profil exige un processus élevé (elevation = "toujours") … le serveur MCP … n'ouvre jamais d'invite d'élévation », aucune invite, pas de `temoin.txt`, journal d'échec écrit (« Fin (échec) »). `elevation = "jamais"` s'exécute normalement. Variante serveur élevé (« exige un processus non élevé ») : à faire sous élévation |
| R-20 | Partage et compte de test | UTILISATEUR | Fait par l'utilisateur : OK (confirmé par la connexion de R-21) |
| R-21 | Partage UNC avec identifiants du coffre | PARTIEL | Secret listé par son nom ; copie 1 fichier, code 0 ; journal « Réseau : connecté à \\127.0.0.1\sr_test (utilisateur sr_test) », sans mot de passe. Contenu relu par un second profil lisant le partage (« alpha »). `net use` et `Get-Content` non lancés |
| R-22 | Mauvais mot de passe | PARTIEL | « Erreur réseau : connexion à \\127.0.0.1\sr_test impossible, avec l'identifiant « sr_test » : identifiants refusés par le serveur (nom d'utilisateur ou mot de passe incorrect) [code 1326] » ; journal d'échec écrit, sans le mot de passe ; `r22` absent du partage (relu par un profil). `net use` non lancé |
| R-23 | Secret introuvable | PARTIEL | Plan et exécution : « Secret : secret « inexistant » introuvable dans le coffre » ; le programme « avant » ne s'exécute pas, rien copié, pas de `temoin.txt`. `net use` non lancé |
| R-24 | Coffre portable | UTILISATEUR | CLI |
| R-25 | Mot de passe maître | UTILISATEUR | CLI |
| R-26 | Variables `%LABEL%` / `%SERIAL%` | UTILISATEUR | CLI, diskpart |
| R-27 | Deux volumes de même étiquette | UTILISATEUR | CLI, diskpart |
| R-28 | Un zip par fichier | OK | Simulation : 3 copies, rien écrit. Réel : `a.txt.zip`, `sous/b.txt.zip`, `photo.png.zip`, aucun fichier non compressé. `b.txt.zip` : marqueur `syncrust:par_fichier:1`, 1 entrée `b.txt` taille 12, mtime 1700000005, `verifie = true`, `chiffree = false`. Second passage : 0 copie, 0 suppression, archives non réécrites (tailles et dates identiques) |
| R-29 | Archive unique | OK | Simulation sans `essai.zip` ; réel `d/essai.zip` ; marqueur `syncrust:unique:1`, `verifie = true`, entrées `a.txt`, `sous/`, `sous/b.txt` (mtime 1700000005) ; second passage 0 copie ; variante `sauve.zip` |
| R-30 | AES-256 avec secret du coffre | OK | Journal « archive ZIP unique … (Deflate niveau 6, AES-256) » ; `zip-secret` : `verifie = true`, `chiffree = true` ; `zip-autre` : « mot de passe incorrect ou données altérées » ; `absent` : « secret « absent » introuvable dans le coffre » ; sans nom (avec `verifier`) : lecture réussie. Aucun mot de passe dans les réponses, journaux ni fichiers |
| R-31 | Miroir et archive unique | OK | 2e passage : 2 copies, 3 suppressions ; archive = `a.txt` (13 o) et `nouveau.txt` seuls ; 3e passage : 0/0 ; `d` ne contient que `p.zip` |
| R-32 | Archive étrangère jamais remplacée | PARTIEL | Archives étrangères simulées par des fichiers texte (`faux.zip`, `p2.zip`), `Compress-Archive` non lancé. `par_fichier` : le plan avertit pour `faux.zip`, `notes.txt` et `p2.zip` ; réel : `a.txt.zip` créé, erreur « faux.zip existe et n'est pas une archive SyncRust : elle n'est jamais remplacée », code 2 ; après suppression de la source : code 0, rien supprimé. `unique` : `p2.zip` refusé au plan et à l'exécution. Empreintes SHA-256 de `faux.zip`, `p2.zip` et `notes.txt` identiques avant et après. Voir écart 5 (message du refus `unique`) |
| R-33 | Combinaisons de compression refusées | OK | Les quatre refus avec les messages attendus ; `f.toml` accepté, exécution : « Secret : secret « inexistant » introuvable dans le coffre », aucune archive. Voir écart 6 |
| R-34 | Ouverture avec 7-Zip | UTILISATEUR | 7-Zip |
| R-35 | `syncrust_supprimer` ne suit pas un lien | PARTIEL | Jonction supprimée seule, `g/f.txt` intact. Lien symbolique de fichier non testé (non élevé). Le refus de la suppression de `.` n'a pas été envoyé : le garde-fou de la session a bloqué l'appel (suppression de la racine) |
| R-36 | Un journal par exécution | OK | Deux exécutions de `p` (secondes différentes) et deux de `q` (dossier gauche absent, même seconde) : 4 journaux distincts, dont `q_20261208-144210.log` et `q_20261208-144210_2.log`. Voir écart 7 (suffixe) |
| R-37 | Programme « avant » par `cmd` | OK | Simulation : « Programme « avant » non exécuté (simulation) » ; réel : code 0, `o.txt` créé dans « dossier avec espace », 4 octets ; `a.txt` copié |
| R-38 | Miroir : pas de répétition d'avertissement | OK | Deux plans et deux exécutions : aucune action, `avertissements` vide, 0 suppression, `d/orphelin/x.db-wal` conservé |
| R-39 | Chemins réseau | OK | `a.toml` et `b.toml` (casse et séparateurs) acceptés ; `c`, `d`, `e` : « chemin réseau non autorisé (option --racine-reseau) » ; `f` : « reseau.droite refusé : « droite » n'est pas un partage réseau autorisé (option --racine-reseau) » |
| R-40 | Serveur sans options | UTILISATEUR | Demande un second serveur lancé avec la seule option `--racine` et deux lancements PowerShell |
| R-41 | Réponses des outils v0.3 | OK | `syncrust_creer_lien`, `syncrust_lire_securite`, `syncrust_definir_securite`, `syncrust_definir_attributs`, `syncrust_lister_zip` : chemins relatifs, ni dossier de test, ni nom d'utilisateur, ni SID `S-1-5-21…`. Voir écart 3 (cas d'erreur et autres outils) |
| R-42 | Coffre confiné, écriture seule | OK | `remplace` false puis true ; `data/secrets` contient `coffre.cle` (32 o) et `coffre.toml` ; `supprime` true puis false ; mot de passe vide refusé (« « mot_de_passe » ne peut pas être vide ») ; aucun mot de passe renvoyé. Voir écart 8 (liste « vide ») |
| R-43 | `syncrust_verrouiller` | OK | 0 et 301 : « « secondes » doit être compris entre 1 et 300 » ; absent et dossier : « le chemin doit désigner un fichier existant » ; `../dehors.txt` refusé ; verrou 10 s : `verrou_reel = true`, écriture pendant le verrou refusée (os error 32), réussie après expiration |
| R-44 | Nettoyage | UTILISATEUR | PowerShell administrateur |

## Écarts

Aucun n'est bloquant. Classement : défaut du moteur, attendu de recette erroné ou à préciser, limitation d'environnement.

### Défauts probables du moteur (mineurs)

1. **Message VSS trompeur hors élévation (R-15).** Quand le serveur n'est pas élevé, `Instantanes::preparer` renvoie un jeu vide en mode `non`. En mode `si_verrouille`, l'erreur de copie finit par « (VSS : les instantanés VSS ne sont pas activés) », alors que le journal vient de dire « VSS indisponible : élévation requise ». Le profil demande bien le VSS : le message devrait reprendre la cause réelle (`crates/syncrust-core/src/vss.rs`, `couvrir`, branche `ModeVss::Non`).
2. **Dossier de destination créé avant l'échec du secret (R-33).** Avec `f.toml` (secret `inexistant`), l'exécution échoue comme prévu mais laisse un dossier `d` vide, créé avant la résolution du secret. Le test dit « refusé avant tout effet » : aucune archive, mais un effet sur le disque. À comparer avec R-23, où la destination réseau n'est pas touchée.
3. **Chemins absolus dans des réponses MCP (R-41, confidentialité).** Les cinq outils de R-41 sont conformes sur le cas nominal. En revanche :
   - `syncrust_definir_attributs` avec `../x` répond « Chemin hors du dossier racine de test : » suivi du chemin absolu normalisé du **parent** de la racine, alors que `syncrust_lire_securite`, `syncrust_definir_securite` et `syncrust_verrouiller` citent `../x` ;
   - `syncrust_ecrire_fichier`, `syncrust_supprimer`, `syncrust_creer_profil` et `syncrust_executer` (champs `journal` et `rapport.journal`) renvoient le chemin absolu complet ; plusieurs erreurs de profil (« le dossier de gauche n'existe pas », archive illisible) aussi. Ce comportement vient de la v0.2 et n'est pas dans le périmètre de R-41 ; à trancher : l'étendre aux outils v0.2 ou l'accepter pour un serveur de test.
4. **Compteur `reessais` à 0 en cas d'échec (R-14).** Le journal indique « nouvelle tentative 1/1 », l'erreur « après 2 tentative(s) », mais `rapport.reessais = 0`. Le compteur n'est mis à jour qu'en cas de succès (R-13 : `reessais = 2`).
5. **Archive étrangère non lisible : message sans « marqueur » (R-32).** Le test attend un message qui cite le « marqueur ». Avec une archive qui n'est pas un ZIP valide (limite de ma simulation, voir plus bas), le message est « n'est pas une archive ZIP lisible (invalid Zip archive: Could not find EOCD) : elle n'est jamais remplacée ». Le cas d'un vrai ZIP sans marqueur reste à vérifier avec `Compress-Archive`. Le message cite aussi le chemin absolu.

### Attendus de recette erronés ou à préciser

6. **R-33** : l'attendu « aucun fichier de profil n'existe pour a, b, c, e » est vrai, mais le dossier `d` est créé par l'exécution de `f` (écart 2) ; préciser « aucune archive dans `d` ».
7. **R-36** : l'attendu parle d'un suffixe `_1` ; le moteur écrit `_2` pour la seconde exécution de la même seconde (la première n'a pas de suffixe). Corriger l'attendu en `_2`. De plus, `syncrust_executer` sans `simulation` est une simulation : les journaux des deux premiers appels sont des journaux de simulation.
8. **R-42** : « Liste vide » après les suppressions n'est vrai que si le coffre ne contient aucun autre secret. Lors d'un déroulé complet, `partage-test`, `partage-faux`, `zip-secret` et `zip-autre` (R-21 à R-30) y sont encore : attendre « s1 absent de la liste ».
9. **R-01** : l'attendu « recréer `lf` → … existe déjà » suppose que les liens symboliques existent ; sans privilège, la 2e création de `lf` répond « privilège … absent ». Vérifié avec la jonction `jonc` : « r03/r01/g/jonc existe déjà ».
10. **R-05** (« ../hors.lnk ») et **R-35** (« supprimer `.` ») sont des tests de refus qui écrivent ou suppriment hors de `r03` ou à la racine : un agent soumis à un garde-fou ne peut pas les lancer. À faire par l'utilisateur (voir plus bas). Pour R-35, sauvegarder `_tests` avant : un défaut de confinement supprimerait la racine entière.

### Observations (limitations d'environnement ou mineures)

11. **Non élevé, sans mode développeur** : tous les liens symboliques sont refusés (« privilège de création de liens symboliques absent … »). Les tests R-01 à R-06, R-12 et R-35 ont donc été rejoués avec des jonctions et des liens physiques, ce qui couvre le même code de parcours (liens non suivis, `suivre`, `copier_lien`, cible réécrite, suppression du lien seul) mais pas la nature `symbolique_fichier` / `symbolique_dossier`.
12. **Horodatage des avertissements de réessai (R-13)** : les deux avertissements « nouvelle tentative 1/3 » et « 2/3 » portent la même heure (14:38:20), quatre secondes après « Éléments analysés » (14:38:16), alors que la pause est de 2 s par tentative. Les horodatages semblent posés à la fin ; sans conséquence pour le résultat.
13. **`rapport.avertissements` incomplet** : seul l'avertissement de sécurité NTFS (R-11) y figure. Les avertissements du plan ou du VSS (cycle de lien, archive étrangère, « VSS indisponible ») n'apparaissent que dans le journal et dans `syncrust_plan`. Comportement hérité de la v0.2, à documenter.
14. **R-17** : le moteur n'a pas pu être éprouvé, ni élevé ni non élevé, faute d'ACE de refus effective : `syncrust_definir_securite` ajoute toujours un contrôle total pour l'utilisateur courant en tête de DACL (comportement voulu, R-09).
15. **DACL du volume de test** : la lecture de sécurité d'un fichier neuf montre deux ACE héritées pour `SYSTEM` (`0x1201bf` puis `FA`). Pas une anomalie du moteur (DACL héritée du volume) ; signalé pour éviter la surprise.

## Reste à faire par l'utilisateur

- **Passage avec un serveur élevé** (mode développeur ou administrateur, `--autoriser-vss` conservé) :
  - R-01 à R-06, R-12 (étape lien), R-35 : liens symboliques `symbolique_fichier` et `symbolique_dossier` ; R-05 : jonction sortante (PowerShell) puis nettoyage ; R-05 : `../hors.lnk` (refus attendu) ;
  - R-11 (2e passe : propriétaire, groupe et SACL copiés, code 0), R-15, R-16 (VSS réel : `lus_depuis_instantane`, compte `Win32_ShadowCopy` avant/après), R-17 (`icacls /deny`, privilège de sauvegarde), R-19 variante « exige un processus non élevé ».
- **Étapes PowerShell des tests déjà faits par MCP** : R-09 (`icacls` : héritage coupé, Utilisateurs en (R)) ; R-21, R-22, R-23 (`net use` : aucune connexion restante vers `\\127.0.0.1\sr_test`, `Test-Path C:\sr_test_partage\r22` et `r23` faux, contenu de `C:\sr_test_partage\r21\a.txt`) ; R-12 (`Get-Item -Force …f.txt`).
- **Tests marqués « CLI » ou « par l'utilisateur »** : R-00, R-18 (UAC), R-24, R-25 (coffre portable, mot de passe maître), R-26, R-27 (disques virtuels), R-34 (7-Zip), R-40 (second serveur `--racine` seul, plus les deux lancements avec `--racine-reseau` invalide), R-44 (nettoyage).
- **R-32** : refaire l'étape `Compress-Archive` (vrai ZIP sans marqueur) pour `faux.zip` et `p2.zip` et vérifier que le refus d'`unique` cite le « marqueur ».
- **R-35** : suppression de `.` (refus attendu), après sauvegarde de `_tests`.
- **Nettoyage** :
  - dans `r03` : dossiers `r01` à `r43` ;
  - dans le coffre du serveur de test (`data/secrets`) : secrets `partage-test`, `partage-faux`, `zip-secret`, `zip-autre` ;
  - sur le partage : dossier `r21` (R-44 le supprime avec le partage) ;
  - dans `r03` : les restes de la recette v0.2 (`a1`, `a2`, `j1`, `p1`… `r3`, `journaux`, `outil`, etc.) ne sont pas de cette passe et n'ont pas été touchés.
