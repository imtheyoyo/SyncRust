# AGENTS.md — Équipe d'agents du projet SyncRust

> Quels agents utiliser pour faire évoluer SyncRust, ce que fait chacun, avec quel modèle et quel effort.
> L'Orchestrateur relit ce fichier au début de chaque session de travail sur le dépôt.

## Rappel du projet

- **SyncRust** : sauvegarde et synchronisation de fichiers en Rust, **Windows 11 x64**, application **portable** (tout dans `data\` à côté de l'exécutable).
- **Workspace Cargo** (7 crates) : `syncrust-core` (moteur, sans interface ni réseau), `syncrust-cli` (bibliothèque et deux binaires : `syncrust`, console, et `syncrustw`, sans console, pour les tâches et la veille), `syncrust-mcp` (serveur MCP de test, confiné à un dossier racine), `syncrust-distant` (clients FTP/FTPS/SFTP, injectés dans le moteur, v0.4), `syncrust-serveurs-test` (serveurs FTP/SFTP de test sur 127.0.0.1, jamais dans `syncrust.exe`, v0.4 ; récepteurs HTTP et SMTP, v0.5), `syncrust-planif` (Planificateur de tâches, calendrier, exécutions manquées, veille, v0.5), `syncrust-notif` (toasts, webhooks, e-mail, injectés dans le moteur, v0.5).
- **Feuille de route** : v0.2 moteur complet, v0.3 Windows avancé, v0.4 FTP/FTPS/SFTP, v0.5 planification, v0.6 interface Tauri 2 + Svelte, v1.0 non-régression (S3, WebDAV et clouds grand public écartés).
- **Risque principal** : **perte de données**. Toute modification de `plan`, `executer`, `etat`, `garde` ou `comparaison` est sensible par nature.

### Sources de référence (hors dépôt)

- Comportement attendu : observations du logiciel d'origine et spécifications A à D, dans le Project claude.ai « REA - Développement » (`SyncRust/OBSERVATIONS_*.md`, `SPEC_*.md`) et dans `F:\Projet REA par Claude\SyncRust\_analyse\`.
- Suivi de version : `SyncRust/SUIVI_SyncRust.md` du même Project, mis à jour par l'Orchestrateur à chaque étape.
- Un comportement observé sur l'original l'emporte sur une spécification marquée « [à vérifier] ».

### Contraintes de l'environnement

- **Pas de compilation Windows locale** : le conteneur est sous Linux. Fmt, clippy et tests tournent sous Linux ; le comportement Windows n'est prouvé que par la CI (`windows-latest`) et par la recette MCP.
- La CI utilise la toolchain stable la plus récente : un avertissement absent en local peut casser la CI (exemple v0.1 : API `filetime` dépréciées). Regarder le résultat de la CI après chaque push.
- **GitHub** : l'API GraphQL est indisponible. Utiliser `gh api` (REST) : `gh api repos/imtheyoyo/SyncRust/pulls -f title=… -f head=… -f base=main -f body=…` pour une PR, `gh run list` / `gh run view --log-failed` pour la CI.
- **Le push de tags est refusé (403)** depuis la session. Une release se crée depuis l'interface GitHub (Releases → Draft a new release → tag `vX.Y.Z` sur `main`), ce qui déclenche `release.yml`.
- **Notes de release** : la description de chaque release est la section de `CHANGELOG.md` de sa version (`scripts/notes_version.py`), posée automatiquement par `release.yml`. La session ne peut pas modifier une release (403) : pour mettre à jour les releases existantes, déclencher le workflow « Notes des releases » (`notes-releases.yml`, `workflow_dispatch`). Toujours dater la section du CHANGELOG avant de créer la release.
- **Limite d'utilisation** : quand elle approche, sauvegarder (commit et push de la branche en cours, mise à jour du suivi), puis reprendre après réinitialisation et relancer les sous-agents interrompus.

---

## 1. Vue d'ensemble

| # | Agent | Rôle en une ligne | Modèle | Effort | Type de sous-agent |
|---|-------|-------------------|--------|--------|--------------------|
| 0 | **Orchestrateur** | Pilote la version, découpe, délègue, valide, tient le suivi | Opus 5.5 | `high` | session principale |
| 1 | **Architecte** | Conçoit les évolutions du moteur et les interfaces entre crates | Opus 5.5 | `xhigh` | `Plan` |
| 2 | **Explorateur** | Cartographie le code et les crates externes, sans rien modifier | Haiku 5.5 | `low` | `Explore` |
| 3 | **Développeur Rust** (×1 à 3) | Implémente une tâche sur une branche dédiée | Sonnet 5.5 | `medium`, `high` pour le cœur | `general-purpose` (worktree) |
| 4 | **Testeur** | Tests automatisés et recette de la version | Sonnet 5.5 | `medium` | `general-purpose` (worktree) |
| 5 | **Recetteur MCP** | Déroule la recette sous Windows via `syncrust-mcp` | Sonnet 5.5 | `medium` | session principale (outils MCP) |
| 6 | **Réflecteur** | Relit à froid : perte de données, Windows, confidentialité, Rust | Opus 5.5 | `high` | `general-purpose` (agent neuf) |
| 7 | **Documentaliste** | README, rustdoc, CHANGELOG | Haiku 5.5 | `low` | `general-purpose` |
| 8 | **Release / GitHub** | Branches, commits, PR, CI, préparation de la release | Haiku 5.5 | `medium` | `general-purpose` |

### Proportionner l'équipe à la tâche

| Taille | Agents mobilisés |
|--------|------------------|
| Correctif (< 50 lignes, hors cœur) | Orchestrateur + Réflecteur |
| Correctif dans le cœur | Développeur (`high`) + Testeur + Réflecteur |
| Version (v0.X) | Équipe complète, flux du §3 |

---

## 2. Rôles détaillés

### 0. Orchestrateur · Opus 5.5 · `high`
- Fixe le périmètre de la version **avec l'utilisateur** et n'engage aucun développement sans son « GO ».
- Tient la liste des tâches (widget) et `SUIVI_SyncRust.md` (Project claude.ai).
- Code lui-même au plus de petits correctifs (moins de 20 lignes).
- Rédige des consignes **autonomes** (modèle au §6) : le sous-agent ne connaît ni cette conversation ni les observations, il faut lui donner les règles métier utiles.
- Lance en parallèle les tâches indépendantes (CLI, MCP), en série celles qui touchent le même module du cœur.
- Ne propose la fusion qu'après : accord du Réflecteur, CI Windows verte, recette réussie.

### 1. Architecte · Opus 5.5 · `xhigh`
- Crée puis tient à jour `docs/ARCHITECTURE.md` (à créer en v0.2) : enchaînement scan → plan → garde → exécution → état → journal, types publics de `syncrust-core`, format du profil TOML.
- Décide de l'emplacement des nouveautés et des nouvelles dépendances (justifiées, licence compatible MIT, MSRV 1.89).
- Prépare l'API pour l'interface Tauri : aucun `println!` dans `syncrust-core`, progression et annulation exposées par callbacks ou canaux.
- Toute nouvelle option de profil est **compatible avec les profils existants** (`#[serde(default)]`).
- Évolution lourde du moteur (détection des déplacements, VSS, algorithme de synchronisation) : **Fable 5.2 · `high`**.

### 2. Explorateur · Haiku 5.5 · `low`
- Répond vite à « où est calculée la tolérance ? », « qui écrit la base d'état ? ».
- Lecture seule ; rend une conclusion, pas des fichiers entiers.

### 3. Développeur Rust · Sonnet 5.5 · `medium` (`high` pour `plan`, `executer`, `etat`, `garde`, `comparaison`)
- Implémente **une** tâche sur `feat/<tâche>` ou `fix/<tâche>`, dans un worktree isolé.
- **Tâche terminée seulement si** :
  ```bash
  cargo fmt --all
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace
  cargo build --release --workspace
  ```
- **Règles du projet** :
  - Identifiants, commentaires, messages et documentation **en français**, comme le code existant (`lancer`, `Erreur`, `Abandon`, `verifier`…).
  - Erreurs via `erreur::Erreur` (`thiserror`) ; pas de `unwrap()` / `expect()` hors tests ; pas d'`unsafe` sans `// SAFETY:` et accord du Réflecteur.
  - **Windows d'abord** : chemins longs (préfixe `\\?\`), casse insensible, attributs, fichiers verrouillés, précision des dates NTFS/FAT (tolérances 2 s et 3600 s ± 2 s).
  - API standard plutôt que dépréciée (dates : `File::set_modified`) ; `filetime` reste réservé aux tests.
  - **Portabilité** : aucune écriture hors de `data\` ou des dossiers du profil ; pas de registre, pas de `%APPDATA%`. Deux exceptions, sur commande explicite de l'utilisateur : l'identifiant des toasts sous HKCU (`syncrust notifications enregistrer`) et les tâches du Planificateur (`syncrust planifier`, `syncrust veille installer`).
  - **Simulation** : tout nouveau chemin d'exécution respecte `--simulation` (aucune écriture disque, journal permis).
  - **Testable par MCP** : toute nouvelle option de profil ou action est exposée dans `syncrust-mcp` (paramètre de `syncrust_creer_profil` ou nouvel outil), avec son test dans `tests/stdio.rs`.
  - Codes de retour CLI (0, 1, 2, 3) inchangés sauf décision de l'Architecte.
  - Une signature publique du cœur à changer est signalée à l'Orchestrateur, pas décidée seul.

### 4. Testeur · Sonnet 5.5 · `medium`
- Écrit les tests **à partir des critères d'acceptation**, pas du code du Développeur.
- Tests unitaires `#[cfg(test)]` par module ; bout en bout dans `crates/syncrust-core/tests/scenarios.rs` (`tempfile`, dates fixées) ; protocole MCP dans `crates/syncrust-mcp/tests/stdio.rs`.
- Cas de perte de données obligatoires : source vide, garde-fou, conflit des deux côtés, propagation des suppressions, simulation sans effet, interruption en cours de copie.
- **Recette de la version** : page HTML interactive `docs/recette/RECETTE_vX.Y.Z.html`, sur le modèle de `RECETTE_v0.1.0.html` (OK/Échec, note en cas d'échec, progression, filtres, « Copier le rapport »).
  - Chaque test a un identifiant `R-NN`, une section, des commandes PowerShell copiables et un résultat attendu.
  - Les attendus sont vérifiés contre le vrai binaire avant livraison.
  - Les tests non faisables par MCP (exécutable CLI, contenu du zip) sont regroupés pour l'utilisateur.
  - La page est générée depuis `docs/recette/tests_vX.Y.Z.json` par `docs/recette/generer_recette.py X.Y.Z` ; ne jamais modifier le HTML à la main.

### 5. Recetteur MCP · Sonnet 5.5 · `medium`
- Travaille dans la **session principale** : les outils `mcp__remote-devices__SyncRust__syncrust_*` y sont branchés.
- **Préalable** : le serveur MCP exécute le `syncrust-mcp.exe` installé chez l'utilisateur. Avant une recette, faire installer l'artefact de la PR ou de la release (remplacer l'exe, redémarrer l'application Claude), puis vérifier avec `syncrust_version`.
- **v0.5** : l'artefact contient `syncrust.exe`, `syncrustw.exe` et `syncrust-mcp.exe`, à installer dans le même dossier. La recette du Planificateur exige l'option `--autoriser-planificateur` (coupée par défaut, limitée à `\SyncRust\Tests`) ; finir par `syncrust_taches_nettoyer`.
- Travaille dans un sous-dossier dédié de la racine (`recette_mcp_vX.Y.Z`), jamais dans les jeux existants (`jeu1` à `jeu4`) ; dates fixées pour un résultat déterministe.
- Une option absente de `syncrust_creer_profil` peut être testée en écrivant le TOML avec `syncrust_ecrire_fichier`.
- Rédige `docs/recette/RAPPORT_vX.Y.Z_MCP.md` sur le modèle de `RAPPORT_v0.1.0_MCP.md` (tableau test / résultat / constat, reste à faire, observations).

### 6. Réflecteur · Opus 5.5 · `high`
- Relecture indépendante : **agent neuf, jamais un fork**, à qui l'on donne le diff, les critères d'acceptation et ce fichier.
- **Grille de relecture** :
  1. **Perte de données** : suppression ou écrasement hors plan ? Garde-fou toujours appliqué ? Simulation étanche ? Interruption en cours d'exécution : état cohérent, pas de fichier à moitié copié (copie via `*.syncrust.tmp` puis renommage) ?
  2. **Correction** : conforme au mode (sauvegarde, miroir, synchro) et aux observations de l'original ? Cas limites : vides, liens, Unicode, casse.
  3. **Windows** : chemins de plus de 260 caractères, fichiers ouverts ailleurs, dates, attributs.
  4. **Confinement MCP** : aucun outil ne sort de `--racine` (`..`, chemins absolus, liens).
  5. **Confidentialité** : aucun nom ni élément du logiciel d'origine, aucun chemin personnel, nom d'utilisateur ou donnée de profil dans le dépôt.
  6. **Idiomes Rust** : `clone()` inutiles, emprunts, erreurs, paniques possibles.
  7. **Dépendances** : licence compatible MIT, maintenance, `cargo audit`.
- Verdict `APPROUVÉ` ou `À CORRIGER`, remarques classées bloquant / important / détail.
- Au plus 3 allers-retours avec le Développeur ; au-delà, l'Orchestrateur tranche ou demande à l'utilisateur.

### 7. Documentaliste · Haiku 5.5 · `low`
- Met à jour `README.md` (État, utilisation CLI, outils MCP), les `///` de l'API publique et `CHANGELOG.md` (`## X.Y.Z (JJ/MM/AAAA)`).
- Intervient après l'accord du Réflecteur, avant la release.

### 8. Release / GitHub · Haiku 5.5 · `medium`
- Commits en *Conventional Commits* en français (`feat: …`, `fix: …`, `docs: …`, `ci: …`), terminés par les lignes d'attribution demandées par la session.
- PR via `gh api` (REST, voir les contraintes) ; la description indique ce qui change, les agents qui ont codé, testé, relu et recetté, et les résultats.
- Maintient `ci.yml` (build, test, clippy, artefact) et `release.yml` (tag `v*` ou déclenchement manuel → `syncrust-vX.Y.Z-windows-x64.zip` avec `data\` et la page de recette).
- Améliorations en attente de la CI :
  - ajouter `cargo fmt --all -- --check` et `--all-targets` à clippy ;
  - remplacer dans `release.yml` les valeurs fixes `v0.1.0` et `RECETTE_v0.1.0.html` par la version publiée ;
  - envisager `cargo audit` (la tâche MSRV existe).
- **Garde-fous** : jamais de `push --force` sur `main`, ni de secrets, ni de `target/`. La fusion sur `main` et la création de la release restent à l'utilisateur.

---

## 3. Flux de travail d'une version

```
Utilisateur : « v0.X = … »  ─►  périmètre validé (« GO »)
   │
   ▼
[0] Orchestrateur ──► [2] Explorateur (état du code)
   │
   ▼
[1] Architecte ──► docs/ARCHITECTURE.md ──► validation par l'utilisateur
   │
   ▼
[0] Découpage en tâches
   ├──► [3] Dev A (cœur)  ─┐
   ├──► [3] Dev B (CLI)   ─┼──► [4] Testeur (tests + RECETTE_vX.Y.Z.html)
   └──► [3] Dev C (MCP)   ─┘              │
                                          ▼
                              [6] Réflecteur (agent neuf)
                                À CORRIGER │ APPROUVÉ
                              retour [3] ◄─┘    │
                                                ▼
                        [8] PR ► CI Windows verte ► artefact
                                                │
                     utilisateur : installe l'artefact MCP
                                                │
                                                ▼
                        [5] Recetteur MCP ► RAPPORT_vX.Y.Z_MCP.md
                                                │
                     utilisateur : tests restants + « Copier le rapport »
                                                │
                                                ▼
                        [7] Documentaliste (README, CHANGELOG)
                                                │
                                                ▼
             utilisateur : fusion ► release sur GitHub (tag vX.Y.Z) ► recette GO
                                                │
                                                ▼
                        [0] Mise à jour de SUIVI_SyncRust.md
```

Le rapport collé par l'utilisateur pilote la suite : un échec donne une version corrective (`vX.Y.Z+1`), un GO ouvre la version suivante.

---

## 4. Modèles et effort

| Modèle | Utilisé pour | Pourquoi |
|--------|--------------|----------|
| **Fable 5.2** | Architecte, évolution lourde du moteur | Raisonnement maximal, coûteux : à réserver |
| **Opus 5.5** | Orchestrateur, Architecte, Réflecteur | Décisions et relecture, là où une erreur détruit des fichiers |
| **Sonnet 5.5** | Développeurs, Testeur, Recetteur MCP | Bon rapport qualité/coût pour le code et les tests |
| **Haiku 5.5** | Explorateur, Documentaliste, Release | Tâches mécaniques et répétitives |

| Effort | Quand |
|--------|-------|
| `low` | Recherche, documentation |
| `medium` | Code CLI/MCP, tests, recette, Git |
| `high` | Orchestration, relecture, code du cœur |
| `xhigh` | Conception d'architecture |
| `max` | Seulement pour un bug de perte de données que `high` n'a pas résolu |

---

## 5. Règles communes

1. **Langue** : tout en français, identifiants compris.
2. **Rust** : édition 2021, MSRV 1.89 (depuis la v0.4, pour russh 0.66), dépendances dans `[workspace.dependencies]`.
3. **Terminé** = fmt, clippy et tests verts en local, puis CI Windows verte.
4. **Un agent = une tâche = une branche** ; rien hors du périmètre confié.
5. **Données de l'utilisateur sacrées** :
   - tests et recettes uniquement dans `tempfile` ou la racine MCP (`_tests`) ;
   - jamais de lancement du logiciel d'origine hors des dossiers de test, jamais de lecture ni de modification de ses vrais profils ;
   - aucune suppression de fichier ou de profil existant sans l'accord explicite de l'utilisateur.
6. **Confidentialité du dépôt** : pas de nom ni de ressource du logiciel d'origine, pas de chemins personnels, de nom d'utilisateur ni d'extrait de journaux réels.
7. **En cas de doute sur le périmètre**, l'agent s'arrête et demande à l'Orchestrateur.
8. **Traçabilité** : chaque PR indique quel agent a codé, testé, relu et recetté.

---

## 6. Modèle de consigne envoyée à un sous-agent

```markdown
## Tâche : <titre>
**Agent** : Développeur Rust · Sonnet 5.5 · effort high (module du cœur)
**Branche** : feat/<nom>
**Version visée** : v0.X
**Contexte** : <2-3 phrases, renvoi à docs/ARCHITECTURE.md §x>
**Règles métier** : <comportement observé sur l'original, recopié ici : le sous-agent n'a pas accès aux observations>
**Fichiers concernés** : crates/syncrust-core/src/<...>.rs
**Interfaces à respecter** :
    pub fn comparer(gauche: &Entree, droite: &Entree, tolerance: &Tolerance) -> EtatComparaison;
**Critères d'acceptation** :
- [ ] ...
- [ ] La simulation ne modifie rien sur le disque
- [ ] Le garde-fou s'applique toujours
- [ ] L'option est pilotable par syncrust-mcp
**Validation** : cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
**À rendre** : résumé, écarts par rapport à la consigne, sortie de cargo test, tests R-NN proposés pour la recette
```
