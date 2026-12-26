# Journal des modifications

## 0.5.0 (non publiée)

Planification, veille, journaux et notifications. Un profil v0.1 à v0.4 se lit, se réécrit et s'exécute à l'identique ; seul le format de journal par défaut change (JSON Lines et HTML au lieu du texte ; `[journal] texte = true` rétablit le `.log`).

### Moteur
- Profil : clé `id`, sections `[planification]`, `[[declencheurs]]`, `[notifications]` (`toast`, `webhook`, `email`) et `[journal]`. Configuration globale facultative `data\syncrust.toml` (`[veille]`, `[planificateur]`, `[notifications]`, `[smtp.<nom>]`).
- Journal structuré `.jsonl` (schéma versionné, écrit au fil de l'eau), page `.html` autonome sans script ni ressource externe, texte v0.4 en option ; rotation `garder_nombre` et `garder_jours`, désactivée par défaut.
- Exécution unique : verrou nommé par profil, valable entre la ligne de commande, les tâches, la veille et le serveur MCP. Un profil occupé donne le code 3 sans aucune action.
- Durée maximale (`duree_max_min`, `--duree-max`) et Ctrl+C : arrêt entre deux actions, code 3.
- Versions `$SRV$` (toutes versions précédentes) : avec `max_versions`, plusieurs sauvegardes du même fichier dans la même seconde pouvaient supprimer la version la plus récente. Un numéro libéré par la purge n'est plus repris.
- Synchronisation arrêtée ou en erreur (durée maximale, Ctrl+C, `max_erreurs`, connexion perdue, processus tué) : l'état de base retient désormais les actions réussies. Auparavant (toutes versions), un fichier dont la suppression avait été propagée, puis restauré à la même date, était effacé au passage suivant. Si l'état de base ne peut pas être enregistré, aucune suppression n'est propagée (code 3).
- Synchronisation en erreur à chaque passage : un fichier supprimé des deux côtés, ou exclu par un filtre, restait dans l'état de base ; restauré ou de nouveau inclus d'un seul côté, il était effacé. Il est maintenant oublié dès le début de l'exécution (disque et distant).
- Synchronisation distante avec `copie.verifier` : connexion perdue entre la mise en version de l'ancien fichier et la mise en place du nouveau, la destination absente ne passe plus pour supprimée.
- `data\syncrust.toml` illisible : l'exécution a lieu avec les valeurs par défaut (fichier ignoré en entier, donc aucun compte SMTP), avec un avertissement et le code 1.
- `planifier` refuse d'ajouter l'identifiant au profil pendant une de ses exécutions.
- Historique des exécutions par profil (`data\planif\historique\<id>.jsonl`).
- Journaux et historique rangés dans un dossier synchronisé : jamais copiés, supprimés ni en conflit, des deux côtés (un miroir supprimait le journal en cours). Les autres fichiers du dossier des journaux restent traités. Leur nombre est donné par un avertissement au journal, sans effet sur le code de retour. Un journal disparu pendant l'exécution donne un avertissement.
- Profil `elevation = "toujours"` lancé dans une console : la première passe, avant la relance en administrateur, n'est ni notifiée comme un échec ni inscrite à l'historique.

### Planificateur de tâches et veille (`syncrust-planif`)
- Une tâche par profil dans `\SyncRust` : quotidien, hebdomadaire, mensuel, une fois, ouverture de session, répétition ; comptes connecté, avec mot de passe (jamais enregistré par SyncRust) ou sans mot de passe. Diagnostic et réparation ; une tâche étrangère n'est jamais modifiée.
- Veille : déclencheurs périodique, fichiers, périphérique, raccourci clavier, programme ; file d'attente, rechargement des profils, une seule veille par dossier de données et par session.
- Ouverture de session : `syncrust veille installer` crée la tâche `\SyncRust\Veille`, `desinstaller` la supprime.
- Exécutions manquées (rien dans les 12 minutes) signalées par `syncrust taches verifier` et par la veille, une seule fois chacune, avec un toast si `signaler_manquees = true`.
- Toasts de la veille : début d'une exécution interactive, exécution manquée, raccourci refusé par Windows, volume arrivé sous une autre lettre.
- Correctifs de la relecture indépendante :
  - déclencheur « fichiers » : les données de SyncRust sous le dossier surveillé ne repoussent plus sans fin le lancement ; attente de calme plafonnée ; une modification faite pendant une exécution est sauvegardée ensuite (un passage de contrôle en synchro) ;
  - dossier absent ou volume débranché : surveillance rétablie d'elle-même, avec une exécution ;
  - **autre disque à la même lettre** : plus aucune exécution automatique du profil (tous les déclencheurs, raccourci compris), ni surveillance, ni adoption du disque ; les demandes en attente sont annulées. Le disque attendu de chaque côté est gardé dans `data\veille\volumes.json`. Levé au retour du bon disque ou après un `syncrust run` manuel. Auparavant, un miroir pouvait partir sur un autre disque et y supprimer des fichiers ;
  - dossier absent au démarrage, sur un volume jamais vu : surveillé à son arrivée avec un avertissement, sans exécution immédiate ;
  - lancement refusé (profil occupé) : reprogrammé au lieu d'être oublié ;
  - profil dupliqué (même `id`) : la tâche de l'original n'est plus remplacée ni supprimée, et la copie ne prend plus sa place dans la veille ;
  - `taches reparer` ne détourne plus les tâches d'une autre installation (`autre_installation`) ; un profil illisible, sur un lecteur débranché, ou absent avec l'exécutable de la tâche, n'est plus « orphelin » (`illisible`) ;
  - `taches reparer` continue après un profil en échec, et rend alors le code 1 ;
  - changement de `file_attente` en cours de route : la file avance ;
  - déclencheur périphérique refusé si aucun côté du profil n'est sur le volume arrivé ; la bonne lettre donnée dans la minute n'est plus prise pour un doublon ;
  - rechargement d'un profil : `au_demarrage` n'est plus rejoué, les programmes déjà lancés restent connus ;
  - une planification en erreur n'arrête plus la recherche des exécutions manquées des autres profils ; une tâche jamais exécutée n'affiche plus le 30/11/1999.

### Notifications (`syncrust-notif`)
- Toasts Windows (identifiant inscrit par la commande `syncrust notifications enregistrer` seulement), webhooks (réessais, jeton et URL dans le coffre, aucune redirection), e-mail (STARTTLS ou TLS, journal joint en ZIP).
- Un échec est écrit au journal, sans secret, et ne change jamais le code de retour. La réponse du serveur n'est pas citée quand la requête porte un secret du coffre.
- `jeton_coffre` refusé sur `http://` hors boucle locale (jeton en clair).
- Dépendances : `notify`, `roxmltree`, `ureq` (épinglé à 3.5.0), `lettre`.

### CLI
- Second exécutable `syncrustw.exe`, sans console, pour les tâches et la veille ; il est ajouté à l'archive de la release.
- Commandes `planifier`, `deplanifier`, `taches`, `veille`, `journal`, `notifications` ; options `--declencheur`, `--donnees`, `--duree-max` et `--interactif` de `run`.

### Serveur MCP et serveurs de test
- Option `--autoriser-planificateur`, coupée par défaut : tâches réelles dans `\SyncRust\Tests` seulement, exécutées avec le confinement du serveur (`--executer`).
- Récepteurs HTTP et SMTP de test sur 127.0.0.1, seules destinations permises aux notifications ; leurs ports sont transmis aux tâches de recette (`--recepteurs-test`).
- Nouveaux outils pour les journaux, le verrou, le Planificateur, la veille (horloge simulée, événements injectés) et les notifications ; `syncrust_creer_profil` accepte `planification`, `declencheurs`, `notifications` et `journal`.

### Documentation
- README, ARCHITECTURE et recette `docs/recette/RECETTE_v0.5.0.html` (39 tests, dont 6 à faire par l'utilisateur).
- Limites connues : veille dans une session ouverte seulement, volumes sans lettre non détectés, exécution manquée notifiée par toast seulement.

## 0.4.0 (13/12/2026)

Emplacements distants : `gauche` et `droite` peuvent être une URL `ftp://`, `ftpes://` (TLS explicite), `ftps://` (TLS implicite) ou `sftp://`. Un profil sans URL suit exactement le chemin de la v0.3 ; toutes les options nouvelles ont une valeur par défaut.

### Socle et moteur
- Profil : sections `[distant.gauche]` et `[distant.droite]` (`identifiant`, `cle_privee`, `phrase_cle`, `cle_hote`, `premier_contact`, `empreinte_certificat`, `mode_ftp`, `liste`, `mdtm_par_fichier`, `encodage`, `pose_date`, `decalage_dates_s`, `delai_connexion_s`, `delai_operation_s`, `essais`, `pause_s`, `reprise`, `reprise_seuil_mo`, `traduire_noms`) ; `identifiant` et `phrase_cle` sont des NOMS d'entrées du coffre. Une URL avec identifiants (`user@`), un protocole inconnu, `.` ou `..` sont refusés. `Profil::verifier_coherence()` refuse les options qui ne concernent pas le protocole du côté, la compression, `[securite]`, `[reseau.*]`, `liens = copier_lien`, `liens_physiques` et `liens = suivre` (gauche distante) avec un côté distant, ainsi que deux côtés distants identiques ou imbriqués.
- Moteur : scan et plan d'un côté distant (`distant/scan.rs`, `distant/dates.rs`), exécuteur générique entre deux emplacements (`distant/executer.rs`) avec garde-fous, versions `$SRV$`, vérification après copie et `methode_lente` ; table des dates distantes (`<profil>.dates_distantes.json`) pour les serveurs qui ne gardent pas les dates ; registre de reprise (`<profil>.reprise.json`, entrées purgées après 30 jours).
- Trait `Emplacement` : `prendre_avertissements` (défaut : aucun) ; les avertissements d'un client distant (mise de côté non supprimée, date non posée…) vont dans le rapport (code de retour 1) en plus du journal, sans doublon avec l'avertissement agrégé des dates non posées. Les avertissements d'un scan distant (collision de casse, lien ignoré) atteignent eux aussi le rapport ; ceux d'un côté local restent au journal.
- Rapport : `reprises`, `octets_repris`, `reconnexions`, `dates_non_posees`, `verifications_echouees`, `cles_hote_memorisees`.

### Protocoles (`syncrust-distant`)
- FTP, FTPES et FTPS (suppaftp, rustls avec `ring`, certificat validé par le système ou épinglé par `empreinte_certificat`, jamais de repli en clair) : modes passif et actif, `MLSD` ou `LIST` (+ `MDTM`), `MFMT`, `SITE UTIME` ou `MDTM` pour poser la date, encodage UTF-8 ou Latin-1, décalage horaire.
- SFTP (russh 0.66.1, russh-sftp, tokio) : mot de passe ou clé OpenSSH/PuTTY (ed25519, RSA, ECDSA), phrase de passe prise dans le coffre, dates posées par `SETSTAT`, remplacement atomique (`posix-rename`, sinon mise de côté).
- Écriture sûre : temporaire `<nom>.syncrust.tmp` puis renommage ; mise de côté `<nom>.ancien.syncrust.tmp` quand le serveur refuse un renommage écrasant ; jamais de fichier final tronqué. Reprise après coupure dans l'exécution (reconnexions) et d'une exécution à l'autre (fichiers d'au moins `reprise_seuil_mo` Mio).
- Traduction des noms interdits (`: * ? " < > |`, espace final) commune au FTP et au SFTP (`noms.rs`) ; un nom invalide, en collision de casse ou qui passe par un lien est ignoré avec un avertissement.
- Hôtes SFTP connus : `data\hotes_connus`, premier contact mémorisé seulement en exécution réelle, clé changée refusée dans tous les contextes et avant toute authentification, `cle_hote` imposée, `premier_contact = "refuser"`.
- Dépendances : `suppaftp`, `russh`, `russh-sftp`, `tokio`, `rustls` (épinglé à 0.23.47), `rustls-platform-verifier`, `sha2`, `rcgen` (serveurs de test seulement). Version minimale de Rust : 1.89 (russh 0.66).

### CLI
- `syncrust hote lister|oublier|verifier` : `verifier <url sftp>` se connecte SANS s'authentifier, affiche l'empreinte de la clé d'hôte et propose de la mémoriser (`--oui`, `--delai`) ; `--donnees <dossier>` change le dossier `data`.
- `syncrust run` et `syncrust plan` utilisent les clients distants ; un premier contact en simulation ou en plan n'écrit rien.

### Serveur MCP et serveurs de test
- Toute URL distante est refusée par défaut ; `--hote-distant <préfixe>` (répétable) et `--serveurs-test` l'autorisent. Une URL avec identifiants est toujours refusée.
- Crate `syncrust-serveurs-test` : serveurs FTP, FTPS implicite et SFTP sur 127.0.0.1 (ports de recette 52121, 52990 et 52222), pannes et variantes injectables (coupure, refus de connexion, dates, `MFMT`, `SETSTAT`, corruption à l'écriture…). Jamais inclus dans `syncrust.exe` (contrôlé en CI).
- Outils : `syncrust_serveurs_test_demarrer`, `_etat`, `_arreter`, `_configurer`, `_regenerer` ; `syncrust_hotes_lister`, `syncrust_hote_oublier`. Comptes et secrets de test déposés dans le coffre de la racine (`test-ftp`, `test-sftp`, `test-sftp-phrase`, `test-sftp-nue`).
- `syncrust_ecrire_fichier` : paramètre `repeter` (gros fichiers, borné à 64 Mio au total) ; `syncrust_lister` : `avec_temporaires` ; `syncrust_creer_profil` : options `distant` documentées ; les refus d'URL citent « gauche » ou « droite ».
- Correctifs de la recette MCP v0.4 : `verifications_echouees` ne compte que les échecs définitifs, comme l'exécuteur disque (un échec intermédiaire suivi d'une réussite reste au journal) ; plus d'avertissement « nom réservé ignoré » pour le `*.syncrust.tmp` d'un transfert inscrit au registre de reprise ; `syncrust_lister` : `avec_reserves` montre aussi `$SRV$` (marqué `reserve`).
- Test de bout en bout `stdio_v04_distant.rs` (coupures, hôtes connus, clé changée, corruption simulée…).

### Correctifs de la relecture indépendante
- Copie SFTP vers SFTP (deux côtés distants) : panique « Cannot start a runtime from within a runtime » corrigée (source lue hors du `block_on`, pipeline conservé) ; FTP→SFTP, SFTP→FTP et FTP→FTP testés de bout en bout.
- Racine distante absente : une gauche distante absente est refusée (« le dossier de gauche n'existe pas : <url> »), au plan comme à l'exécution, comme une gauche locale en v0.3 (auparavant listée vide : un miroir aurait supprimé toute la droite) ; en synchro avec un état de base, une droite distante absente est aussi refusée. Une droite absente reste créée à la première écriture. Seul « absent » prouvé (FTP 550, SFTP `NoSuchFile`) vaut absence ; tout autre refus reste une erreur. Nouvelle méthode `Emplacement::racine_absente`.
- FTP : `SIZE` et `CWD` ne concluent à l'absence que sur 550 ; la restauration d'une mise de côté ne fait jamais RNTO vers un fichier dont l'absence n'est pas prouvée.
- SFTP : reconnexions bornées par `essais` pour chaque opération (un délai dépassé permanent bouclait sans fin) ; erreur fatale ensuite.
- Versions : proposées sans dépendre de la liste en direct (une liste en panne faisait perdre l'ancien contenu sans version) ; le client SFTP ne compte plus de version pour une simple création.
- FTP : une ligne `MLSD`/`LIST` non reconnue rend le dossier illisible (écarté des deux côtés, avertissement ; à la racine, le scan échoue) au lieu d'être ignorée ; mois français et allemands courants reconnus (`Mär`, `Mai`, `Okt`, `Dez`, `févr.`…).
- Liens et éléments spéciaux distants écartés des deux côtés (un fichier local homonyme n'est ni copié par-dessus, ni supprimé en synchro) ; SFTP : un mode sans bits de type mais avec une taille est un fichier.
- Écriture distante sous le nom déjà présent (casse, dossiers compris) : plus de doublon `Photo.JPG` / `photo.jpg`.
- Performances : listes des dossiers tenues à jour en place, date d'un fichier écrit relue seule (`Emplacement::lire_element`) : nombre de listes indépendant du nombre de fichiers.
- Nom local non transposable (`100%.txt`) : écarté des deux côtés avec son équivalent serveur, avec un avertissement (au lieu d'une erreur de copie et d'une suppression possible du fichier serveur en miroir). Nouvelle méthode `Emplacement::nom_intransposable`.
- Contrôle de recouvrement : `localhost`, `127.0.0.0/8` et `::1` désignent le même hôte.
- FTP : chemin avec CR, LF, NUL, `.` ou `..` refusé avant tout envoi. SFTP : toute écriture refusée en simulation et pour un plan.
- SFTP : un `posix-rename` fait juste avant une coupure est reconnu comme réussi après la reconnexion.
- `syncrust hote verifier` demande l'algorithme de la clé déjà mémorisée (plus de fausse alerte « A CHANGÉ » avec un serveur qui offre plusieurs clés).
- Table des dates : une ligne `LIST` sans heure (format année) est comparée au jour près (champ `date_au_jour`).
- MCP : `syncrust_hote_oublier` n'accepte plus que l'hôte du serveur SFTP de test démarré (refus clair sinon, renvoi à `syncrust hote oublier`).
- Journal : une connexion perdue définitivement n'écrit plus deux fois la même ligne d'erreur.
- Serveurs de test : pannes `refuser_size`, `list_mois_allemands`, `lignes_illisibles`, `fichiers_sans_type`, `couper_apres_renommage` (exposées par `syncrust_serveurs_test_configurer`) et seconde clé d'hôte SFTP ECDSA ; emplacement en mémoire : panne `refuser_listes_apres`, nœud `Special`.

### Documentation
- README : emplacements distants, schéma `[distant.*]`, protocoles (`ftps` implicite, `ftpes` explicite), hôtes connus, `syncrust hote`, options MCP, limites connues ; ARCHITECTURE : modules et invariants de la v0.4 ; recette `docs/recette/RECETTE_v0.4.0.html` (42 tests, entièrement par MCP).
- Limites connues : plage de ports du mode actif non configurable, pas de transferts parallèles, liens SFTP ignorés, lecture seule distante ignorée, ZIP vers un serveur refusé.

## 0.3.0 (11/12/2026)

Windows avancé : liens, sécurité NTFS, fichiers verrouillés, instantanés VSS, élévation, réseau, coffre de secrets, volumes, compression. Tout est désactivé par défaut : un profil v0.2 se lit, se réécrit et se comporte à l'identique.

### Socle commun
- Profil : nouvelles sections `elevation`, `[securite]`, `[liens]`, `[verrous]`, `[reseau.gauche]` / `[reseau.droite]`, `[secrets]`, `[compression]`, toutes avec une valeur par défaut qui reproduit la v0.2 (et non réécrites quand elles valent leur défaut) ; `Profil::verifier_coherence()` refuse les combinaisons contradictoires avant tout effet.
- Moteur : `lancer_avec_options` (options de lancement, `Session` qui possède instantanés et connexions réseau et les libère même sur erreur) ; trait `Emplacement` pour une destination qui n'est pas un dossier ordinaire.
- Windows : modules `win` (chemins longs) et `privileges` (jeton) ; le code `unsafe` est réservé à l'API Windows, chaque bloc porte un commentaire `// SAFETY:` (lint imposé).
- Rapport : champs `liens_copies`, `liens_physiques_crees`, `securites_copiees`, `lus_depuis_instantane`, `reessais` ; nouvelles actions de plan (copie de lien, copie de sécurité) ; la date posée sur une destination est celle du contenu réellement lu.
- Dépendances : `zip`, `aes-gcm`, `argon2`, `getrandom`, `zeroize`, `rpassword`, `windows-sys`, `windows`, `windows-link`. Version minimale de Rust : 1.88 (résolveur 3, tâche d'intégration continue dédiée).

### Champs inconnus du profil
- Une clé absente du modèle (faute de frappe, ex. `[liens] traitement = "suivre"`) n'est plus ignorée sans bruit : elle est signalée par une ligne d'avertissement du journal (`profil : champ inconnu ignoré : liens.traitement`), sans changer le code de retour. Les clés de `[variables]` sont libres. `plan` (CLI et `syncrust_plan`) et `syncrust_creer_profil` (clés de `options`) renvoient ces avertissements dans `avertissements`.
- `calculer_plan` / `syncrust_plan` : un dossier de gauche absent est refusé comme à l'exécution (au lieu d'un plan vide).

### Liens (lot A)
- `[liens]` : `fichiers` et `dossiers` valent `ignorer` (défaut, comportement v0.2), `suivre` (le contenu de la cible est copié en éléments réels ; refusé en synchro) ou `copier_lien` (le lien est recréé à l'identique) ; `corriger_cible` réécrit les cibles absolues situées sous la racine source ; `ignorer_jonctions_systeme` ; `liens_physiques` recrée à destination les liens physiques (sauvegarde et miroir).
- `suivre` : un lien dont la cible est un ancêtre, chevauche un lien déjà suivi, est pendante ou sort du dossier de confinement est ignoré avec un avertissement ; profondeur limitée.
- On n'écrit et on ne supprime jamais à travers un lien ; un lien remplacé ou supprimé l'est seul, sa cible reste intacte ; un lien n'est jamais mis en version.

### Sécurité NTFS (lot A)
- `[securite]` : copie du propriétaire, du groupe, de la DACL et, en option, de la SACL (`copier`, `proprietaire`, `groupe`, `dacl`, `sacl`) ; `comparer` détecte une sécurité seule modifiée (action « sécurité », sauvegarde et miroir).
- La sécurité est appliquée au fichier temporaire avant le renommage. Sans privilège, propriétaire, groupe et SACL sont retirés avec un seul avertissement et la DACL est copiée ; un volume sans ACL donne un seul avertissement.
- Jamais d'ACL modifiée sur les racines ni sur la source en sauvegarde et miroir.
- MCP : outils `syncrust_creer_lien`, `syncrust_lire_securite` (SID remplacés par des alias), `syncrust_definir_securite` (contrôle total de l'utilisateur courant toujours ajouté) et `syncrust_definir_attributs`.

### Verrous, VSS et élévation (lot B)
- `[verrous]` : `essais` et `pause_s` (nouvelles tentatives sur un fichier verrouillé), `vss` (`non`, `si_verrouille`, `toujours`), `lecture_sauvegarde` (relecture avec le privilège de sauvegarde en cas d'accès refusé).
- VSS `toujours` : si le VSS n'a pas pu être activé (non autorisé, non élevé, fournisseur en erreur, volume non pris en charge), l'avertissement est aussi dans `rapport.avertissements` (code de retour 1) en exécution réelle ; `si_verrouille`, simulation et plan : journal seulement, code 0.
- VSS : instantané non persistant, sans writers, libéré automatiquement par Windows ; jamais d'instantané en simulation ni pour `plan` ; on lit dans l'instantané, on n'y écrit jamais ; la date posée est celle du contenu lu.
- `elevation = "toujours"` ou `"jamais"` : la CLI interactive relance l'exécution avec l'invite UAC (`--sans-elevation` pour l'éviter) ; sans console interactive et dans le serveur MCP, l'échec est clair et le programme « avant » ne s'exécute pas.
- MCP : outil `syncrust_verrouiller` (verrou de 300 s au plus, 16 simultanés).

### Réseau, coffre et volumes (lot C)
- `[reseau.gauche]` / `[reseau.droite]` : connexion temporaire à un partage `\\hote\partage` avec les identifiants d'une entrée du coffre (`identifiant`, `identifiant_d_abord`, `sans_identite_courante`, `ne_pas_deconnecter`) ; on ne déconnecte que ce qu'on a créé et jamais une connexion existante d'un autre utilisateur (erreur claire) ; un échec arrête l'exécution avant le scan, journal écrit.
- Correctif (recette R-47) : un partage déjà connecté SANS lettre de lecteur (`net use \\hote\partage /user:…`) n'était pas détecté ; SyncRust se connectait par-dessus puis fermait en fin d'exécution la connexion de l'utilisateur. La connexion existante est maintenant détectée par énumération des connexions de la session (`WNetOpenEnumW`) et par la table de `net use` (`NetUseGetInfo`) ; avec un identifiant configuré, une connexion d'un autre utilisateur, ou dont l'utilisateur n'est pas identifiable, arrête l'exécution avec une erreur claire sans rien tenter ; sans identifiant, elle est réutilisée. Une connexion présente avant SyncRust n'est jamais fermée.
- Coffre de secrets chiffré (AES-256-GCM) dans `data\secrets\` : protection par fichier-clé (défaut, portable, sans saisie) ou par mot de passe maître (`[secrets] protection = "mot_de_passe"`, Argon2id, variable `SYNCRUST_MOT_DE_PASSE_MAITRE` ou saisie). Commande `syncrust secret ajouter | lister | supprimer`.
- Variables de volume `%LABEL=…%`, `%SERIAL=…%`, `%LABELVOL=…%`, `%SERIALVOL=…%`, `%LABELOF=…%`, `%SERIALOF=…%`, `%DISKLABEL%`, `%DISKSERIAL%` et `%IGNORE_ERR%` ; plusieurs volumes de même étiquette sont une erreur sauf `%IGNORE_ERR%`.
- MCP : options `--racine-reseau \\hote\partage` (répétable) et `--autoriser-vss`, désactivées par défaut ; outils `syncrust_secret_definir`, `syncrust_secret_lister`, `syncrust_secret_supprimer` (coffre dans `<racine>\data\secrets`, jamais de valeur renvoyée).

### Compression (lot D)
- `[compression]` : `mode` = `aucune` (défaut), `par_fichier` (`x.ext` devient `x.ext.zip`) ou `unique` (une archive dans `droite`, nom `nom_archive`, `%PROFILENAME%.zip` par défaut) ; `niveau` Deflate de 0 à 9 ; `non_compresses` (extensions stockées telles quelles) ; `chiffrement = "aes256"` avec `mot_de_passe` = nom d'une entrée du coffre.
- Une archive existante n'est jamais modifiée sur place (reconstruction, relecture, renommage atomique) ; une archive sans marqueur SyncRust n'est jamais remplacée ni supprimée ; les dates sont conservées exactement. Incompatible avec le mode synchro, `versions.droite` en mode `unique`, `securite.copier` et `copier_lien`.
- MCP : outil `syncrust_lister_zip` (entrées, marqueur, vérification avec le mot de passe d'un secret du coffre).

### Corrections de défauts de la v0.2
- `syncrust_supprimer` ne suit plus un lien en dernier composant : le lien est supprimé seul, sa cible n'est jamais touchée.
- Nom de journal unique : deux exécutions de la même seconde ne s'écrasent plus.
- Programmes lancés par `cmd` : arguments passés tels quels (`raw_arg`), les guillemets et les espaces fonctionnent.
- Un dossier conservé parce qu'il ne contient que des éléments exclus ne répète plus l'avertissement de suppression.

### Sécurité
- Les privilèges Windows (restauration, sécurité, sauvegarde) ne sont activés que le temps d'une opération : une garde RAII rétablit l'état précédent du jeton.
- Aucune connexion réseau existante n'est jamais fermée par SyncRust (ni en simulation, ni pour `plan`, ni en exécution réelle, avec ou sans `ne_pas_deconnecter`) : une connexion sous un autre utilisateur arrête l'exécution avec une erreur claire (utilisateur existant cité, jamais de mot de passe) qui propose `net use \\hote\partage /delete` ou l'adresse IP du serveur.
- Les réponses de TOUS les outils MCP (v0.2 et v0.3) donnent des chemins relatifs à la racine (séparateur `/`, `.` pour la racine), sans SID ni nom d'utilisateur : `syncrust_ecrire_fichier`, `syncrust_supprimer` et `syncrust_creer_profil` renvoient un chemin relatif ; `syncrust_version` renvoie `"racine": "."` ; tout chemin absolu de la racine cité par une erreur du cœur, un rapport d'exécution ou un journal renvoyé est remplacé par son chemin relatif (les journaux écrits sur disque ne sont pas modifiés). Un partage `--racine-reseau` n'est pas un chemin personnel et reste tel quel.
- Les mots de passe (coffre, archives, connexions) sont effacés de la mémoire à la libération, n'apparaissent dans aucun journal, rapport ni message, et sont retirés de l'environnement des programmes « avant » et « après ».

Limites connues :
- Relance UAC : le processus élevé ouvre sa propre console (sa sortie est dans le journal) et redemande le mot de passe maître, sauf si la variable `SYNCRUST_MOT_DE_PASSE_MAITRE` est définie.
- Lecture de sauvegarde (`lecture_sauvegarde`) : les flux de données alternatifs du fichier ne sont pas copiés.
- Variable de volume `HWSERIAL` (numéro de série matériel) non prise en charge.
- Protection du coffre par DPAPI reportée (fichier-clé ou mot de passe maître seulement).
- Qui copie le dossier `data\secrets\` entier (fichier-clé compris) obtient aussi les secrets.

## 0.2.0 (06/12/2026)
- Filtres DOS (jokers, un motif sans `\` vaut aussi pour le nom seul) et expressions régulières ; inclusions/exclusions ; taille min/max ; une exclusion qui exclurait tout est refusée.
- Variables `%NOM%` : environnement, variables du profil, dates, heure, `%PROFILENAME%`, `%THISPATH%`, compteur `%AUTOINC%`.
- Attributs Windows : fichiers temporaires ignorés par défaut, système, dossiers cachés/système ; protection des fichiers en lecture seule.
- Décisions paramétrables (sauvegarde/miroir) et résolution des conflits (synchro) ; comparaison du contenu en option ; ne jamais remplacer par un fichier vide.
- Garde-fous par côté (suppressions, remplacements, copies) et nombre maximal d'erreurs.
- Vérification après copie ; versions dans `$SRV$` (caché) avec purge par nombre et par âge.
- Programmes avant/après avec codes acceptés, délai maximal et variables `%RUNRESULT%`, `%PROFILEFAILED%`.
- Sécurité : refus d'écrire à travers un lien ou une jonction ; l'état de synchro n'est jamais effacé par une lecture ; dossiers gauche/droite imbriqués refusés avant toute création ; une action sautée en synchro conserve l'état précédent.
- Journal en heure locale ; suppression d'un dossier non vide (contenu exclu) sans erreur.
- MCP : outils `syncrust_tester_filtre` et `syncrust_developper`, paramètre `options` ; programmes refusés sauf `--autoriser-programmes` ; profils dépendant des variables d'environnement refusés.
- Exclusion par défaut `*.SBSECOR` retirée ; version minimale de Rust 1.85.

Limites connues :
- Pas de garde-fou « exclut tout » pour les expressions régulières (ex. `.`).
- Un motif contenant `/` est découpé en plusieurs motifs (avertissement au journal seulement) ; un chemin s'écrit avec `\`.
- Un compteur `%AUTOINC%` illisible ou supprimé repart à la valeur minimale.
- L'état, le compteur et les journaux sont rangés à côté du profil : ne pas placer le profil dans un dossier synchronisé.
- Pas de nouvelle vérification d'un fichier entre l'analyse et la copie ou la suppression.
- Liens symboliques et jonctions : ignorés à l'analyse et refusés à l'écriture (copie des liens prévue en v0.3), ACL NTFS non copiées.
- Serveur MCP : un filtre contenant un « % » littéral (ex. `50%.txt`) est refusé.
- Serveur MCP avec `--autoriser-programmes` : les programmes peuvent lire l'environnement du serveur.

## 0.1.0 (30/11/2026)
- Fondations : workspace, profil TOML, scan, comparaison, plan sauvegarde/miroir/synchro, simulation, exécution, journal texte, CLI, CI Windows.
- Serveur MCP `syncrust-mcp` (confiné à un dossier racine de test).
