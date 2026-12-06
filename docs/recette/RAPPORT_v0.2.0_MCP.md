# Rapport de recette v0.2.0 — exécutée par MCP sous Windows (06/12/2026)

Exécutable : `syncrust-mcp.exe` 0.2.0 (artefact CI de la PR #2), dossier racine `_tests`, sous-dossier `r02`. Dates fixées (mtime Unix) pour des résultats déterministes. Contenus des dossiers `$SRV$` vérifiés hors MCP (le scan les ignore toujours).

**Résultat : 47 tests OK, 0 échec** (2 passes : `r02` sans `--autoriser-programmes`, puis `r03` avec). Seul R-00 (préparation PowerShell) n'a pas de sens par MCP.

Pour les tests Windows non pilotables directement (attributs, lecture seule, jonction, serveur lancé avec une variable d'environnement), un profil « outil » lance un script PowerShell en programme « avant » qui prépare les fichiers ou vérifie le résultat.

| Test | Résultat | Constat |
|---|---|---|
| R-01 Profil v0.1 | OK | profil écrit à la main avec `*.SBSECOR` : 1 copie, `base.db-wal` exclu, code 0 |
| R-02 Exclusions DOS multiples | OK | `*\*.tmp/\Cache\` : a.tmp et \Cache\ exclus, x\Cache\ retenu |
| R-03 Inclusion .txt + dossiers | OK | |
| R-04 Inclusion sans dossiers | OK | sous-dossier écarté |
| R-05 Regex | OK | `\.BAK$` exclut a.bak (casse ignorée) |
| R-06 Regex invalide | OK | « exclusion n°1 : expression régulière invalide (unclosed group) » |
| R-07 Taille min/max | OK | seul le fichier de 8 o copié |
| R-08 Variables dans la destination | OK | `d\x\2026\a.txt`, journal « Droite : …\d\x\2026 » |
| R-09 Variable inconnue | OK | `%INCONNUE%` laissée telle quelle |
| R-10 %AUTOINC% | OK | s_1, s_2, simulation sans incrément, puis s_1 |
| R-13 Le plus récent écrase | OK | G->D a.txt, D->G b.txt |
| R-14 Le plus grand écrase | OK | D->G a.txt et b.txt |
| R-15 Délai de suppression | OK | vieux.txt supprimé, recent.txt conservé, « 1 suppression(s) différée(s) » |
| R-16 Pas de remplacement par vide | OK | 0 copie, avertissement au journal |
| R-17 Méthode lente | OK | plan vide sans l'option, G->D avec |
| R-18 Conflit synchro | OK | conflit (code 1), puis `conflit = "gauche"` : copie G->D, code 0 |
| R-19 Garde-fou remplacements | OK | code 3, « 3 sur 4, seuil 50 % », rien modifié |
| R-20 Vérification après copie | OK | 1 copie, aucun .syncrust.tmp |
| R-21 Version au remplacement | OK | `$SRV$\a [2026-12-06 14h46m26s].txt` contient « ancien » |
| R-23 Version à la suppression + 2e passage | OK | orph dans `$SRV$`, 2e exécution sans action |
| R-24 Emplacement racine | OK | `d\$SRV$\s\a [...].txt` |
| R-25 Purge max_versions = 2 | OK | restent 2020-01-03 et la version du jour |
| R-26 Simulation sans version | OK | versions_creees = 1 (prévisionnel), rien déplacé |
| R-27 / R-41 Noms réservés | OK | perso.syncrust.tmp et Sous/$SRV$ ignorés et signalés au journal |
| R-34 Exclusion par nom seul | OK | Archives\precieux.txt et Thumbs.db conservés, orphelin supprimé |
| R-38 Dossier orphelin au contenu exclu | OK | 2 passages, code 0, vieux\x.db-wal conservé |
| R-40 Droite dans la gauche | OK | refus en simulation et en réel, g\sous non créé |
| R-42 État jamais effacé | OK | empreinte de e1.etat.json identique après simulation et plan |
| R-43 Programmes sans l'option | OK | « Profil refusé : il définit programme_avant… » |
| R-46 Exclusion qui exclut tout | OK | `**/node_modules` refusé, message clair |
| R-49 Motif avec « / » | OK | avertissement au journal pour `docs/old`, aucun pour `*.tmp`, code 0 |
| R-33 Outils MCP | OK | 11 outils, dont `syncrust_tester_filtre` et `syncrust_developper` |
| R-45 `syncrust_developper` | OK | variables du profil et internes seulement |

## 2e passe (`r03`, serveur avec `--autoriser-programmes`)

| Test | Résultat | Constat |
|---|---|---|
| R-11 Fichier temporaire ignoré | OK | temp.dat (attribut Temporary) non copié |
| R-12 Dossier caché ignoré | OK | cache\ (Hidden) et son contenu non copiés |
| R-22 `$SRV$` caché | OK | `Hidden, Directory` (par dossier et à la racine) |
| R-28 Programme avant bloquant | OK | code 3, « code de retour 3 non accepté (0, 1) », rien copié |
| R-29 Plage de codes acceptée | OK | `0-5` : exécution normale, code 0 |
| R-30 Programme après avec variables | OK | « Succès 0 p2 » écrit (via PowerShell, voir observation cmd) |
| R-31 Programmes ignorés en simulation | OK | « Programme « avant » non exécuté (simulation) », code 0 |
| R-32 Délai dépassé | OK | abandon après 2 s, code 3 |
| R-35 Suppression évitée (lecture seule) | OK | protege.txt et rep\p2.txt conservés, libre.txt supprimé |
| R-36 Remplacement évité (lecture seule) | OK | a.txt « ancien » (ReadOnly), b.txt « nouveau » |
| R-37 Source et destination en lecture seule | OK | ro.txt copié ReadOnly avec sa date ; r2.txt remplacé ; aucun .syncrust.tmp |
| R-39 Jonction de la destination | OK | 2 erreurs « chemin traversant un lien », code 2, externe\ intact |
| R-44 dossier_etat hors racine | OK | refusé, dossier « hors » non créé |
| R-47 Chemin dépendant de l'environnement | OK | « variables d'environnement interdites », aucun dossier créé, pas de fuite |
| R-48 Filtre dépendant de l'environnement | OK | même refus, aucun journal |
| R-45 `syncrust_developper` | OK | `%SYNCRUST_SECRET_TEST%|%THISPATH%|2026` |

## Restent à faire par l'utilisateur (page de recette)
Rien d'obligatoire : tout a été déroulé par MCP. La 1re liste ci-dessous est conservée pour mémoire.
- R-11, R-12 (attributs temporaire et caché), R-22 (`$SRV$` caché), R-35 à R-37 (lecture seule), R-39 (jonction) : non pilotables par MCP.
- R-28 à R-32 (programmes) : à faire avec la page, ou par MCP après ajout de `--autoriser-programmes` dans la configuration Claude.
- R-44, R-47, R-48 (lancements du serveur MCP avec une variable d'environnement) : PowerShell.

## Observations (non bloquantes)
- **Arguments de `cmd` contenant des guillemets** : la bibliothèque standard échappe `"` en `\"`, que `cmd.exe` ne comprend pas ; `cmd /C echo … > "chemin avec espaces"` échoue (code 1). Contournement : PowerShell, ou un chemin sans guillemets. À corriger (transmission brute des arguments pour `cmd`).
- Deux exécutions du même profil dans la même seconde écrivent le même nom de journal : le premier est écrasé.
- Miroir : un dossier conservé parce qu'il contient des fichiers exclus donne l'avertissement « 1 élément(s) … seront supprimé(s) » à chaque passage.
