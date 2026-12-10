# Journal des modifications

## 0.3.0 (non publiée)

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
