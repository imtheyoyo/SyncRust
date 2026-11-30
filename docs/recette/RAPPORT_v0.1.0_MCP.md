# Rapport de recette v0.1.0 — exécutée par MCP sous Windows (30/11/2026)

Exécutable : `syncrust-mcp.exe` 0.1.0 (release v0.1.0), dossier racine de test `_tests`, sous-dossier `recette_mcp`. Dates de test fixées (mtime Unix) pour des résultats déterministes.

**Résultat : 27 tests OK, 0 échec.** Verdict : GO pour la partie moteur.

| Test | Résultat | Constat |
|---|---|---|
| R-03 Création de profil | OK | Profil TOML créé via l'outil (la commande CLI `init` reste à tester) |
| R-04 Profil invalide | OK | Message « unknown variant xxx », rien exécuté |
| R-05 Sauvegarde : copie | OK | 2 copies, 1 dossier créé, code 0 |
| R-06 2e exécution | OK | 0 action |
| R-07 Source modifiée écrase | OK | a.txt = 2 octets, date 1700000100 |
| R-08 Orphelin à droite conservé | OK | orph.txt présent, 0 suppression |
| R-09 Date conservée | OK | mtime identique après copie |
| R-10 Destination plus récente écrasée | OK | contenu de la source restauré |
| R-11 Miroir : orphelin supprimé | OK | plan « supprimer_d », avertissement |
| R-12 Miroir : dossier supprimé | OK | dossier « vieux » et son fichier supprimés (3 suppressions avec R-11) |
| R-13 Synchro 1re exécution | OK | 3 copies, 0 suppression |
| R-14 État de base | OK | état lisible (3 fichiers vus) |
| R-15 Suppression propagée | OK | a.txt supprimé à droite |
| R-16 Conflit | OK | « Taille différente à la même date », code 1, fichiers intacts |
| R-17 Modifié d'un côté propagé | OK | autre.txt = « nouveau » à gauche |
| R-18 Écart 1 s | OK | plan vide |
| R-19 Écart 3601 s | OK | plan vide |
| R-20 Écart 3605 s | OK | plan « copier_g_vers_d » |
| R-21 Simulation | OK | `simulation: true`, rien écrit, journal écrit |
| R-22 Garde-fou | OK | code 3, « Trop de fichiers seront supprimés (1 sur 1) », fichier intact |
| R-23 Journal | OK | profil, mode, simulation, analysés, avertissements, résumé, début/fin |
| R-24 Pas de ligne par fichier | OK | résumé seul |
| R-25 Exclusions par défaut | OK | `*.db-wal` non copié ; .log et .tmp copiés |
| R-26 Source introuvable | OK | erreur « le dossier de gauche n'existe pas » (code 2 CLI à vérifier) |
| R-27 Accents, espaces, « & » | OK | « Dossier é à/fichier ü & test.txt » copié |
| R-28 Casse | OK | `Casse.TXT` / `casse.txt` reconnus comme identiques |
| R-30 Outils MCP | OK | 9 outils exposés et fonctionnels |
| R-31 Confinement | OK | `..\dehors.txt` et un chemin hors racine refusés |

## Restent à faire (commandes de l'exécutable CLI, non couvertes par le MCP)
- R-01 `syncrust.exe --version` et `--help`
- R-02 contenu du zip et absence d'écriture hors dossier
- R-29 `syncrust-mcp.exe` sans `--racine` (code 2)
- Commandes CLI `init`, codes de retour 2 et 3 (R-03, R-04, R-22, R-26 côté CLI)

## Observations
- Une exécution en erreur (R-26) écrit quand même un journal dans `journaux`.
- Les chemins du profil sont enregistrés avec le préfixe `\\?\` quand ils viennent du MCP.
