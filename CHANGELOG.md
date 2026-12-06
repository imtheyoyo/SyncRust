# Journal des modifications

## 0.2.0 (en cours)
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

## 0.1.0 (30/11/2026)
- Fondations : workspace, profil TOML, scan, comparaison, plan sauvegarde/miroir/synchro, simulation, exécution, journal texte, CLI, CI Windows.
- Serveur MCP `syncrust-mcp` (confiné à un dossier racine de test).
