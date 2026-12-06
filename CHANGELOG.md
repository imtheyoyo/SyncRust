# Journal des modifications

## 0.3.0 (en cours)

Lot 0 : socle commun (types partagés, points d'accroche, corrections mineures). Aucune fonction nouvelle n'est active avec un profil v0.2 : il se lit, se réécrit et se comporte à l'identique.

- Profil : nouvelles sections `elevation`, `[securite]`, `[liens]`, `[verrous]`, `[reseau]`, `[secrets]`, `[compression]`, toutes avec une valeur par défaut qui reproduit la v0.2 ; `Profil::verifier_coherence()` refuse les combinaisons contradictoires avant tout effet.
- Moteur : `lancer_avec_options` (options de lancement, `Session` avec instantanés, connexions réseau et capacités de sécurité) ; points d'accroche pour la sécurité NTFS, les liens, les fichiers verrouillés, les instantanés VSS, le réseau et la compression, appelant des modules documentés à signatures figées (`securite`, `liens`, `verrous`, `vss`, `reseau`, `volumes`, `secrets`, `emplacement`, `compression`, `elevation`).
- Windows : modules `win` (chemins longs) et `privileges` (jeton, privilèges), qui portent l'appel de l'API Windows (`unsafe` réservé à l'API Windows, avec `// SAFETY:` imposé par `#![deny(clippy::undocumented_unsafe_blocks)]`).
- Secrets : types `Secret` (affichage masqué, effacement, non sérialisable) et `Coffre` (`Coffre::en_memoire` pour les tests) ; le coffre chiffré arrive avec le lot C.
- Rapport : nouvelles actions et champs partagés (liens, groupes de liens physiques, origine de lecture) ; la date posée sur une destination est celle du contenu réellement lu.
- MCP : options `--autoriser-vss` et `--racine-reseau \\hote\partage` (désactivées par défaut) ; confinement des nouveaux champs ; `syncrust_supprimer` ne suit plus un lien en dernier composant (le lien est supprimé seul).
- CLI : sous-commande de secrets et relance élevée (socles).
- Corrections : arguments de programmes passés à `cmd.exe` avec `raw_arg` ; nom de journal unique (plus d'écrasement entre deux exécutions de la même seconde) ; un dossier conservé parce qu'il contient des éléments exclus ne répète plus l'avertissement de suppression.
- Dépendances déclarées pour les lots A à D : `zip`, `aes-gcm`, `argon2`, `getrandom`, `zeroize`, `rpassword`, `windows-sys`, `windows`, `windows-link`. Version minimale de Rust : 1.88 (résolveur 3, tâche d'intégration continue dédiée).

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
