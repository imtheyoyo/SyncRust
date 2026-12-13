# Rapport de recette v0.4.0 — exécutée par MCP sous Windows (13/12/2026)

Exécutable : `syncrust-mcp.exe` 0.4.0 (réponse de `syncrust_version`, commit `f22b8c1`), lancé avec `--serveurs-test` et `--autoriser-programmes`. Dossier racine `<racine>` (= `_tests`), sous-dossier `r04`. Dates fixées (mtime Unix) quand le test l'exige. Contenus des serveurs de test relus hors MCP (`stat`, `find`, `cmp`) depuis une VM Linux qui voit les fichiers mais ni les ACL ni les attributs Windows.

**Résultat : 40 OK, 2 PARTIEL, 0 ÉCHEC, 0 NON TESTABLE** (42 entrées R-00 à R-41). Aucun défaut bloquant du moteur ; un défaut probable mineur (compteur `verifications_echouees`, R-30) et quelques attendus de recette à corriger (voir « Écarts » et « Attendus à corriger »).

## Environnement constaté

| Constat | Preuve |
|---|---|
| Serveurs de test déjà démarrés avec `ports_libres: true` | R-00 : FTP/FTPES 55064, FTPS implicite 55065, SFTP 55066 (au lieu de 52121/52990/52222) |
| Ports tirés de nouveau après R-01 | `demarrer { ports_libres: true }` après l'arrêt : FTP/FTPES 59125, FTPS implicite 59126, SFTP 59127 ; **empreintes de clé d'hôte et de certificat identiques** à R-00. Tous les tests R-01 à R-41 ont utilisé ces trois ports |
| Liens symboliques permis | `syncrust_creer_lien … symbolique_dossier` accepté (R-33) ; lien listé avec `nature = symbolique_dossier` et cible relative |
| Serveur MCP sans élévation requise pour cette recette | aucun test n'a eu besoin de VSS, de SACL ou de privilège |
| Chemins des réponses MCP | tous relatifs à la racine (`r04/…`, `serveurs_test/…`), aucun chemin absolu ni nom d'utilisateur dans les réponses ou journaux lus |

Mots de passe : `MotDePasseFaux-4242` (R-19), `MotDePasseInutile-1` et `-2`, `PhraseFausse-777` (R-24, R-25) n'ont été transmis qu'à `syncrust_secret_definir`. Recherche après coup (`grep -rI`) dans toute la racine de test, `data` compris : aucune occurrence. Aucune réponse MCP n'a rendu de mot de passe.

Les pannes ont été remises à zéro (`syncrust_serveurs_test_configurer {}`) après chaque test qui en pose. Le dernier état connu avant R-41 : toutes les pannes à `false`/`null`.

Un appel a été refusé par le garde-fou de la session (suppression de `r04` puis de `serveurs_test`, R-41) : voir R-41 et écart 6. Il n'a pas été retenté ni contourné.

## Résultats

Ports : les ports réels (59125 FTP/FTPES, 59126 FTPS implicite, 59127 SFTP) remplacent 52121, 52990 et 52222 dans toutes les étapes.

| ID | Titre | Statut | Note |
|---|---|---|---|
| R-00 | Version et démarrage des serveurs de test | OK | Version 0.4.0 ; `demarrer` (idempotent) rend 3 ports, 4 URL, `empreinte_cle_hote` `SHA256:Vqna…`, `empreinte_certificat` (64 hexa), 3 comptes avec noms de secrets et `cle_privee` ed25519/ecdsa, `secrets_deposes = true`, aucun mot de passe ; `secret_lister` : test-ftp, test-sftp, test-sftp-nue, test-sftp-phrase. Ports différents des ports par défaut (attendu l'admet) |
| R-01 | Arrêt et redémarrage | PARTIEL | `etat` après arrêt : `actifs = false` ; profil vers l'URL distante refusé serveurs arrêtés (« URL distante non autorisée »), accepté après redémarrage ; **empreintes identiques**. Les **ports ont changé** (55064/55065/55066 puis 59125/59126/59127) à cause de `ports_libres` : « mêmes ports » non vérifiable (écart 4) |
| R-02 | Hôtes, ports et URL refusés | OK | Six refus : hôte `example.org` et port 22 (« URL distante non autorisée »), « identifiants interdits dans l'URL : utilisez la clé « identifiant »… » (sans `Secret123`), « protocole non pris en charge : « http:// » », « les composants « . » et « .. » sont interdits », « « gauche » du profil est sous serveurs_test/ ». Aucun `x*.toml` créé |
| R-03 | FTP en clair, passif | OK | code 0, copies 2, dossiers_crees 1 ; serveur : `a.txt` 1700000000, `sous/b.txt` 1700000100 (`stat`), aucun `.syncrust.tmp` ; plan suivant vide ; journal : « FTP non chiffré », « Connexion ftp://… (utilisateur ftptest) », aucun mot de passe |
| R-04 | FTP en mode actif | OK | code 0, copies 1 ; `a.txt` mtime 1700000000 |
| R-05 | TLS explicite avec certificat épinglé | OK | code 0, copies 1 ; journal sans « FTP non chiffré » |
| R-06 | TLS implicite avec certificat épinglé | OK | code 0, copies 1 |
| R-07 | Certificat auto-signé sans épinglage, puis empreinte fausse | OK | « certificat non approuvé par le système (… UnknownIssuer) ; … épinglez son empreinte : empreinte_certificat = "5015…e23b" » (identique à R-00) ; « empreinte du certificat différente de celle épinglée (attendue : 000…, reçue : 5015…) : connexion refusée » ; aucun dossier `r07` côté serveur |
| R-08 | Serveur exigeant TLS, profil en clair | OK | « authentification refusée pour l'utilisateur « ftptest » (Invalid response: [530] 530 TLS requis (AUTH TLS)) » ; après remise à zéro : code 0 |
| R-09 | Miroir FTP : suppression propagée, garde-fou | OK | 1re exécution : suppressions 1, `a.txt` absent ; 2e (source vidée) : code 3, « Trop de fichiers seront supprimés (2 sur 2, seuil 100 %) : exécution abandonnée, rien n'a été supprimé » ; `sous/b.txt` toujours présent |
| R-10 | Noms Unicode et espaces | OK | code 0, copies 2, dossiers_crees 1 ; `été à Sète.txt`, `日本/ファイル.txt` présents côté serveur à l'identique (1700000000) ; plan suivant vide |
| R-11 | Sans MLSD : LIST + MDTM ; sans MDTM par fichier | OK | Avec MDTM par fichier : plan vide, aucun avertissement. Sans (`mdtm_par_fichier = false`) : plan vide + « 2 fichier(s) à date distante non fiable jugé(s) identique(s) sur leur seule taille » |
| R-12 | Sans MFMT ni SITE UTIME : table des dates | OK | copies 1, `dates_non_posees` 1, code 1, avertissement agrégé « 1 date(s) non posée(s) par le serveur distant : comparaison par la table des dates » (cause au journal) ; `r04/r12/p.dates_distantes.json` présent ; plan suivant vide ; après modification locale : `copier_g_vers_d a.txt` |
| R-13 | Serveur en heure locale : décalage | OK | `p.toml` : `d1/a.txt` mtime **1700003600** ; `q.toml` (`decalage_dates_s = 3600`) : `d2/a.txt` mtime **1700000000** |
| R-14 | FTP : coupure et reprise dans la même exécution | OK | code 0, copies 1, reprises 1, `octets_repris` 2 000 000, reconnexions 1, `verifications_echouees` 0 ; `gros.bin` 5 242 880 octets, aucun `.syncrust.tmp` |
| R-15 | FTP : envoi interrompu, reprise à l'exécution suivante | OK | Coupée : code 3, « connexion perdue avec ftp://… : exécution interrompue (aucune tentative (essais = 0)) » ; serveur : `gros.bin` ANCIEN (5 242 880, mtime 1700000000), `gros.bin.syncrust.tmp` 3 000 000 octets. Rétabli : code 0, reprises 1, `octets_repris` 3 000 000, `gros.bin` mtime 1700009000, plus de temporaire. Voir écart 3 |
| R-16 | Téléchargement FTP coupé puis repris | OK | code 0, copies 1, `reprises` 0, `reconnexions` 0 ; `d/gros.bin` 5 242 880 octets mtime 1700009000, aucun temporaire. La coupure a bien eu lieu : `etat` montre `couper_apres_octets = null` (panne consommée) |
| R-17 | Versions `$SRV$` côté SFTP et purge | OK | 1er passage : code 1, `cles_hote_memorisees` 1 ; passages suivants code 0, `versions_creees` 1 chacun ; `$SRV$` limité à 2 fichiers (`a [2026-12-13 08h27m08s].txt`, `…08h27m22s].txt`). Après suppression locale : code 0, suppressions 1, `a.txt` absent, `b.txt` présent, `$SRV$` toujours à 2 versions ; plan vide. Voir écart 5 |
| R-18 | Serveur refusant le renommage écrasant | OK | Deux exécutions code 0, copies 1 chacune ; `c.txt` contenu c2 (taille 12, mtime 1700001000) ; aucun `c.txt.syncrust.tmp` ni `.ancien.syncrust.tmp`. Seul FTP exercé (écart 8) |
| R-19 | Mauvais mot de passe, secret inexistant | OK | « authentification refusée pour l'utilisateur « ftptest » (Invalid response: [530] 530 Identifiants refusés) » ; journal `r04/r19/journaux/p_….log` lu : sans le mot de passe ; second : « secret « inexistant » introuvable dans le coffre » |
| R-20 | Premier contact réel : clé d'hôte mémorisée | OK | `hotes_lister` vide (après `oublier`) ; 1re exécution code 1, « clé d'hôte de [127.0.0.1]:59127 mémorisée : SHA256:… », `cles_hote_memorisees` 1 ; `hotes_lister` : ssh-ed25519 + empreinte ; 2e exécution code 0 sans avertissement ; `a.txt`, `b.txt` mtime 1700000000 |
| R-21 | Premier contact en simulation et en plan | OK | `oublie: true` ; simulation code 0, copies 1, journal « clé d'hôte … acceptée pour cette exécution, non mémorisée (simulation) » ; plan : une action (`c.txt`) ; `hotes_lister` vide ; `c.txt` absent côté serveur |
| R-22 | Clé d'hôte changée | OK | 1re exécution : mémorise (code 1). Après `regenerer cle_hote` : exécution réelle ET simulation refusées : « LA CLÉ D'HÔTE DE [127.0.0.1]:59127 A CHANGÉ (connue : ssh-ed25519 SHA256:Vqna…, reçue : ssh-ed25519 SHA256:Zi4w…) ; si le changement est légitime : `syncrust hote oublier …` » ; `d.txt` absent ; après `oublier` : code 1, nouvelle clé mémorisée, `d.txt` copié |
| R-23 | Empreinte imposée, `premier_contact = refuser` | OK | Empreinte juste : code 0, sans avertissement de mémorisation, `hotes_lister` vide. Fausse : « la clé d'hôte … ne correspond pas à l'empreinte imposée (cle_hote : SHA256:AAA…, reçue : SHA256:Zi4w…) ». `refuser` : « hôte inconnu [127.0.0.1]:59127 (premier_contact = refuser, empreinte reçue : …) ; vérifiez puis mémorisez avec `syncrust hote verifier <url>` » |
| R-24 | Clé ed25519 chiffrée, sans repli mot de passe | OK | Clé + bonne phrase : copies 4 (`a`–`d.txt`), code 1 (clé d'hôte mémorisée) ; phrase fausse : « clé privée … illisible ou phrase de passe incorrecte (SshKey: cryptographic error) » ; sans `phrase_cle` : « … (clé chiffrée : indiquez phrase_cle) ». Aucun des deux mots de passe dans les réponses, journaux ni fichiers |
| R-25 | Clé ECDSA non chiffrée ; clé refusée | OK | `sftpnue` + ECDSA : code 0, copies 4 ; ECDSA présentée à `sftptest` : « authentification refusée par sftp://127.0.0.1:59127/r25b pour l'utilisateur « sftptest » » ; `r25b` non créé |
| R-26 | SFTP : dates exactes ; sans SETSTAT | OK | `r20` : mtime 1700000000 partout ; sans SETSTAT : code 1, `dates_non_posees` 1, « 1 date(s) non posée(s) par le serveur distant : comparaison par la table des dates » ; plan vide ; `p.dates_distantes.json` présent |
| R-27 | Synchro locale ↔ SFTP, conflit | OK | 1re exécution 3 copies ; plan : `copier_d_vers_g a.txt`, `supprimer_g b.txt`, `conflit c.txt` ; exécution code 1 ; `g/a.txt` taille 18 mtime 1700005000, `b.txt` absent, `c.txt` taille 8 inchangé ; `etat` : `a.txt` (18, 1700005000), sans `b.txt`, `c.txt` ancienne valeur (taille 1, 1700000000) |
| R-28 | Distant ↔ distant : FTPS implicite vers SFTP | OK | code 0, copies 2, dossiers_crees 1 ; `été à Sète.txt` et `日本/ファイル.txt` à 1700000000 ; plan vide ; `r04/r28` ne contient que `p.toml` et `journaux` |
| R-29 | SFTP : coupure à l'envoi, puis entre exécutions | OK | Envoi : code 0, copies 1, reprises 1, `octets_repris` 2 500 000, reconnexions 1, 5 242 880 octets sans temporaire. Téléchargement coupé (essais 0) : code 2, « Copie de gros.bin impossible : lecture de la source : /r29/gros.bin : lecture coupée (l'ancienne version est conservée) », `d` ne contient que `gros.bin.syncrust.tmp` (1 000 000 octets). Relance : code 0, reprises 1, `octets_repris` 1 000 000, `gros.bin` complet mtime 1700000000, plus de temporaire |
| R-30 | Corruption à l'écriture : vérification et nouvel essai | OK | code 0, copies 1, 0 erreur ; journal « Vérification de a.bin échouée (tentative 1/3) » puis « … réussie à la tentative 2 » ; serveur : 31 octets, mtime 1700000000, `cmp` identique à la source. Voir écart 1 : `verifications_echouees` reste à 0 |
| R-31 | `methode_lente` à distance | OK | Avec `methode_lente` : plan `copier_g_vers_d a.txt` (contenu différent, date et taille égales) ; sans : plan vide |
| R-32 | Filtres et miroir distant | OK | code 0 ; `garde.txt` copié ; `exclu.tmp` et `Archives/x.txt` toujours présents côté serveur, ni supprimés ni en erreur |
| R-33 | Lien côté serveur ignoré ; collision de casse | OK | Avertissement « lien distant ignoré : lien (les liens ne sont jamais suivis) » dans `rapport.avertissements`, code 1 ; `d` ne contient ni le lien ni le contenu de `r20`. Sous NTFS la seconde écriture (`a.txt`) a remplacé `A.txt` : un seul fichier, `A.txt`, copié ; la collision n'est pas reproductible (cas prévu par l'attendu, couvert par les tests automatiques) |
| R-34 | Simulation distante étanche | OK | code 0, copies 1 ; aucun dossier `r34` dans `serveurs_test/ftp` (`find`) ; `r04/r34` ne contient que `g`, `p.toml`, `journaux` |
| R-35 | Connexion perdue définitivement | OK | code 3, abandon « Copie de a.bin : connexion perdue avec sftp://127.0.0.1:59127/r35 : exécution interrompue » ; journal « 1 action(s) non exécutée(s) » ; pas de `p.etat.json` ; l'« ERREUR : Copie de a.bin : connexion perdue… » n'apparaît qu'une fois |
| R-36 | Profil local de la v0.3 inchangé | OK | code 0, copies 1 ; `p.toml` sans section `[distant]` ; journal sans ligne « Connexion » |
| R-37 | SFTP vers SFTP | OK | Pas de panique ni d'erreur MCP ; code 0, copies 4 ; `r37` : `a`–`d.txt` à 1700000000 ; plan vide ; deux lignes « Connexion » au journal |
| R-38 | Racine distante absente | OK | Plan, simulation et exécution de `s.toml` : « Profil invalide : le dossier de gauche n'existe pas : sftp://127.0.0.1:59127/absent » (sans identifiant) ; `f.toml` : même erreur en `ftp://…/absent` ; `precieux.txt` intact ; `n.toml` : code 0, copies 1, `r38/neuf` créé avec `precieux.txt`. Aucun dossier `absent` côté serveurs |
| R-39 | Ligne de liste FTP non reconnue | OK | 1re exécution : copies 2 ; ligne illisible : code 1, suppressions 0, « dossier distant illisible, ignoré avec son contenu : sous (… ligne non reconnue « perm=r; x_illisible.txt ») », `x_illisible.txt` présent ; LIST à mois allemands (sans MLSD) : code 0, aucune copie ni suppression |
| R-40 | `syncrust_hote_oublier` limité à l'hôte de test | OK | « seul l'hôte du serveur SFTP de test démarré ([127.0.0.1]:59127) peut être oublié ; pour un autre hôte, utilisez « syncrust hote oublier » en ligne de commande » ; `hotes_lister` inchangé |
| R-41 | Arrêter les serveurs et nettoyer | PARTIEL | Fait : hôte oublié avant l'arrêt, serveurs arrêtés (`actifs = false`), `faux-ftp`, `phrase-fausse`, `cle-seule`, `cle-seule-nue` supprimés, `secret_lister` = les 4 secrets de test, `hotes_lister` vide. **Non fait** : `syncrust_supprimer r04` et `syncrust_supprimer serveurs_test` refusés par le garde-fou de la session (suppression récursive de dossiers entiers) ; non retentés. `r04` et `serveurs_test` subsistent (écart 6) |

## Écarts

Aucun n'est bloquant. Classement : défaut du moteur, attendu de recette erroné ou à préciser, limitation d'environnement.

### Défauts probables du moteur (mineurs)

1. **`verifications_echouees` à 0 alors qu'une vérification a échoué (R-30).** Réponse : `rapport.verifications_echouees = 0`, `erreurs = []`, alors que le journal dit « Vérification de a.bin échouée (tentative 1/3) » puis « … réussie à la tentative 2 ». Même famille que l'écart 4 de la v0.3 (`reessais` non mis à jour). Le compteur ne semble compter qu'un échec final. À trancher : compter chaque échec de comparaison, ou renommer le compteur.
2. **Avertissements du journal absents de `rapport.avertissements`.** « élément au nom réservé ignoré : gros.bin.syncrust.tmp (côté droite) » (R-15, R-29) et « clé d'hôte … acceptée pour cette exécution, non mémorisée (simulation) » (R-21) n'apparaissent qu'au journal ; `rapport.avertissements` reste `[]`. Comportement hérité (écart 13 de la v0.3), à documenter.
3. **Avertissement trompeur sur le temporaire de reprise (R-15, R-29).** À l'exécution qui reprend, le journal annonce « élément au nom réservé ignoré : gros.bin.syncrust.tmp » alors que ce même fichier est repris (`reprises 1`). Sans conséquence sur le résultat ; message à nuancer (ou à ne pas émettre pour le temporaire de reprise).

### Attendus de recette erronés ou à préciser

4. **R-01 : « mêmes ports qu'en R-00 ».** Vrai avec les ports par défaut ; faux avec `ports_libres` (les ports sont retirés au redémarrage : 55064/55065/55066 puis 59125/59126/59127). Seules les empreintes sont stables. Écrire : « mêmes empreintes ; mêmes ports si `ports_libres` n'est pas utilisé ».
5. **R-17 : listage de `serveurs_test/sftp/r17`.** `syncrust_lister` du parent ne montre ni le dossier `$SRV$` ni son contenu (seuls `a.txt` et `b.txt`) ; `$SRV$` se lit uniquement en listant `r17/$SRV$` directement (confirmé par `find`). L'attendu ne le dit pas : préciser que `$SRV$` est masqué du listage du parent (si c'est voulu) ou signaler un défaut de `syncrust_lister` (à confirmer par le développeur).
6. **R-41 : suppression de `r04` et `serveurs_test`.** Comme R-35 de la v0.3, un agent soumis au garde-fou de session ne peut pas supprimer ces dossiers entiers. À faire par l'utilisateur. De plus, `serveurs_test` contient les clés clientes et l'état des serveurs : les supprimer oblige à relancer `demarrer` (qui les recrée, d'où de nouvelles empreintes).
7. **R-11** : l'attendu parle d'un « avertissement sur les dates distantes approximatives » ; le texte réel est « 2 fichier(s) à date distante non fiable jugé(s) identique(s) sur leur seule taille ». Aligner l'attendu.
8. **R-18** configure `protocole: tous` mais n'exécute qu'un profil FTP : la mise de côté côté SFTP (SETSTAT/rename sans POSIX) n'est pas vérifiée. Ajouter un passage SFTP ou ramener la panne à `ftp`.
9. **Ports codés en dur** (52121, 52990, 52222) dans les étapes de R-01 à R-40, et `[127.0.0.1]:52222` dans les attendus de R-20 à R-23 et R-40 : utiliser des marqueurs (`<port_ftp>`, `<port_ftps>`, `<port_sftp>`) relus de R-00, puisque `ports_libres` est le mode des exécutions en parallèle. De même `<empreinte_cle_hote actuelle>` (R-23) doit être relue après R-22, la clé ayant changé : l'étape `etat` de R-23 sert à cela (ici, la réponse de `regenerer` donnait déjà la valeur).
10. **R-16** : rien dans les réponses ne prouve que la coupure a eu lieu (`reprises 0`, `reconnexions 0`). Ajouter une étape `syncrust_serveurs_test_etat` : `couper_apres_octets = null` après l'exécution montre que la panne a été consommée.
11. **Préfixes des messages d'erreur.** Les attendus citent le cœur du message ; les réponses ajoutent « Distant : », « Profil invalide : » ou « Secret : » en tête (R-07, R-08, R-19, R-22, R-23, R-24, R-38). Ne pas considérer ce préfixe comme un écart.
12. **R-33** : sous NTFS, `A.txt` puis `a.txt` donnent un seul fichier (`A.txt`, contenu de la seconde écriture) ; l'attendu le prévoit déjà. Préciser dans l'attendu que le fichier unique est alors **copié** (présent dans `d`).

### Observations (limitations d'environnement ou mineures)

13. **Liens symboliques disponibles** dans cette session (différent de la v0.3) : le lien `symbolique_dossier` de R-33 a été créé puis supprimé seul (`syncrust_supprimer` sur le lien : la cible `r20` est restée intacte).
14. **Horodatages** : le serveur et la VM ne sont pas à la même heure locale (la VM affiche l'heure UTC) ; sans effet, les `mtime` fixés sont des secondes Unix.
15. **Profils** : les fichiers `p.toml` stockent les chemins locaux en absolu (`\\?\…`), ce qui est normal ; aucune réponse MCP ne les renvoie en clair (contrairement à la v0.3, écart 3 : les chemins des réponses sont maintenant relatifs).

## Reste à faire par l'utilisateur

- **Nettoyage de la racine de test** : supprimer `<racine>\r04` (dossiers `r01` à `r39`, ainsi que `r19`, `r24`… créés par la recette) et `<racine>\serveurs_test` (ftp, sftp, cles, etat). Les serveurs de test sont arrêtés ; relancer `syncrust_serveurs_test_demarrer` pour une nouvelle passe.
- **Coffre du serveur de test** (`data/secrets`) : seuls les 4 secrets de test (`test-ftp`, `test-sftp`, `test-sftp-nue`, `test-sftp-phrase`) restent, comme prévu.
- **Hors périmètre de cette passe** : essai sur un vrai serveur FTP/FTPS/SFTP (volontairement absent de la recette) ; passage avec des ports par défaut (52121/52990/52222) pour vérifier que R-01 retrouve les mêmes ports.
