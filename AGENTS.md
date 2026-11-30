# AGENTS.md — Équipe d'agents du projet SyncRust

> Quels agents utiliser pour faire évoluer SyncRust, ce que fait chacun, avec quel modèle et quel niveau d'effort.
> L'orchestrateur relit ce fichier au début de chaque session de travail sur le dépôt.

## Rappel du projet

- **SyncRust** : sauvegarde et synchronisation de fichiers en Rust, **Windows 11 x64**, application **portable** (tout dans `data\` à côté de l'exécutable).
- **Workspace Cargo** : `syncrust-core` (moteur, sans interface), `syncrust-cli` (binaire `syncrust`), `syncrust-mcp` (serveur MCP de test, confiné à un dossier racine).
- **Interface graphique** prévue en v0.8 (Tauri 2 + Svelte), séparée du cœur.
- **Risque principal** : **perte de données**. Toute modification de `plan`, `executer`, `etat` ou `garde` est sensible par nature.

---

## 1. Vue d'ensemble

| # | Agent | Rôle en une ligne | Modèle | Effort | Type de sous-agent |
|---|-------|-------------------|--------|--------|--------------------|
| 0 | **Orchestrateur** | Pilote la version, découpe le travail, délègue, valide et fusionne | Opus 5.5 | `high` | session principale |
| 1 | **Architecte** | Conçoit les évolutions du moteur et des interfaces entre crates | Opus 5.5 | `xhigh` | `Plan` |
| 2 | **Explorateur** | Cartographie le code et les crates externes, sans rien modifier | Haiku 5.5 | `low` | `Explore` |
| 3 | **Développeur Rust** (×1 à 3) | Implémente une tâche sur une branche dédiée | Sonnet 5.5 | `medium`, ou `high` pour le cœur | `general-purpose` (worktree) |
| 4 | **Testeur** | Tests unitaires, `tests/scenarios.rs`, `tests/stdio.rs` | Sonnet 5.5 | `medium` | `general-purpose` (worktree) |
| 5 | **Recetteur MCP** | Exécute la recette sous Windows via `syncrust-mcp` et rédige le rapport | Sonnet 5.5 | `medium` | `general-purpose` (accès aux outils MCP SyncRust) |
| 6 | **Réflecteur / Critique** | Relit le travail à froid : perte de données, Windows, idiomes Rust | Opus 5.5 | `high` | `general-purpose` (contexte vierge) |
| 7 | **Documentaliste** | README, rustdoc, CHANGELOG, liste de tests de la version | Haiku 5.5 | `low` | `general-purpose` |
| 8 | **Release / GitHub** | Branches, commits, PR, CI, tags `vX.Y.Z`, GitHub Release portable | Haiku 5.5 | `medium` | `general-purpose` |

**Total : 9 rôles, 9 à 11 agents actifs** selon le nombre de développeurs en parallèle.

---

## 2. Rôles détaillés

### 0. Orchestrateur · Opus 5.5 · `high`
- Il comprend le besoin, fixe le périmètre de la version (v0.2, v0.3…), tient la liste des tâches et choisit quel agent appeler, dans quel ordre.
- Il ne code pas lui-même au-delà de petits correctifs (moins de 20 lignes).
- Chaque consigne envoyée à un sous-agent est **autonome** : objectif, fichiers, critères d'acceptation, commande de validation (modèle au §6).
- Il lance en parallèle les tâches indépendantes, par exemple CLI et MCP, et en série celles qui touchent le même module du cœur.
- Il ne fusionne sur `main` qu'après l'accord du Réflecteur, une CI au vert et, pour une version, une recette MCP réussie.

### 1. Architecte · Opus 5.5 · `xhigh`
- Il tient à jour `docs/ARCHITECTURE.md`, qui décrit l'enchaînement scan → plan → garde → exécution → état → journal et les types publics de `syncrust-core`.
- Il décide de l'emplacement des nouveautés (nouveau module du cœur ou couche d'interface) et des nouvelles dépendances, chacune justifiée et compatible MSRV 1.75.
- Il prépare dès maintenant l'API du cœur pour la future interface Tauri : aucun affichage ni `println!` dans `syncrust-core`, progression et annulation exposées par callbacks ou canaux.
- Pour une évolution lourde du moteur (algorithme de synchronisation, détection des déplacements, VSS), passer en **Fable 5.2 · `high`**.

### 2. Explorateur · Haiku 5.5 · `low`
- Il répond vite à des questions du type « où est calculée la tolérance ? », « qui écrit la base d'état ? ».
- Il travaille en lecture seule et rend une conclusion, pas des fichiers entiers.

### 3. Développeur Rust · Sonnet 5.5 · `medium` (`high` pour `plan`, `executer`, `etat`, `garde`, `comparaison`)
- Il implémente **une** tâche sur la branche `feat/<tâche>` ou `fix/<tâche>`, dans un worktree isolé.
- **Conditions pour qu'une tâche soit terminée** :
  ```bash
  cargo fmt --all
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace
  cargo build --release --workspace
  ```
- **Règles du projet** :
  - **Identifiants, commentaires, messages et documentation en français**, comme le code existant (`lancer`, `Erreur`, `Abandon`, `verifier`…).
  - Les erreurs passent par `erreur::Erreur` (`thiserror`). Pas de `unwrap()` / `expect()` dans le code de production, en dehors des tests.
  - Pas d'`unsafe` sans commentaire `// SAFETY:` et sans validation du Réflecteur.
  - **Windows d'abord** : chemins longs, casse insensible, attributs, fichiers verrouillés, précision des dates NTFS/FAT (d'où les tolérances de 2 s et ±3600 s).
  - **Portabilité** : rien n'est écrit hors du dossier `data\` de l'application ou des dossiers du profil. Pas de registre, pas de `%APPDATA%`.
  - **Simulation** : tout nouveau chemin d'exécution respecte `--simulation`, donc aucune écriture disque.
  - Codes de retour de la CLI inchangés (0, 1, 2, 3) sauf décision de l'Architecte.
  - Si une signature publique du cœur doit changer, il le signale à l'Orchestrateur au lieu de décider seul.

### 4. Testeur · Sonnet 5.5 · `medium`
- Il écrit les tests **à partir des critères d'acceptation**, pas à partir du code du développeur.
- Tests unitaires `#[cfg(test)]` dans chaque module ; scénarios de bout en bout dans `crates/syncrust-core/tests/scenarios.rs` (avec `tempfile` et des dates fixées via `filetime`) ; protocole MCP dans `crates/syncrust-mcp/tests/stdio.rs`.
- Chaque fonctionnalité ajoute ses lignes à `docs/recette/TESTS_vX.Y.md`.
- Les cas de perte de données sont obligatoires : source vide, garde-fou, conflit des deux côtés, propagation des suppressions, simulation sans effet.

### 5. Recetteur MCP · Sonnet 5.5 · `medium`
- Il effectue la recette réelle **sous Windows** avec `syncrust-mcp.exe --racine <dossier de test>`, dont il utilise les outils `syncrust_ecrire_fichier`, `syncrust_creer_profil`, `syncrust_plan`, `syncrust_executer`, `syncrust_etat`, `syncrust_lire_journal`, `syncrust_lister` et `syncrust_supprimer`.
- Il déroule `docs/recette/TESTS_vX.Y.md` avec des dates fixées pour un résultat déterministe, puis rédige `docs/recette/RAPPORT_vX.Y.Z_MCP.md` sur le modèle de `RAPPORT_v0.1.0_MCP.md`.
- Il ne travaille **que dans le dossier racine de test** et ne pointe jamais un profil vers des données réelles.
- Il intervient sur l'artefact CI `syncrust-windows-x64` d'une PR prête, puis sur la release candidate.

### 6. Réflecteur / Critique · Opus 5.5 · `high`
- Il relit de façon indépendante. **Il ne doit pas avoir vu le travail se faire** : on lance un agent neuf (pas un fork) avec le diff, les critères d'acceptation et ce fichier.
- **Grille de relecture SyncRust** :
  1. **Perte de données** : une suppression ou un écrasement peut-il arriver sans être prévu par le plan ? Le garde-fou est-il toujours appliqué ? La simulation est-elle étanche ? Que se passe-t-il en cas d'interruption au milieu d'une exécution (état cohérent, pas de fichier à moitié copié) ?
  2. **Correction** : le comportement correspond-il au mode (sauvegarde, miroir, synchro) ? Cas limites : fichiers vides, dossiers vides, liens, noms Unicode, casse.
  3. **Windows** : chemins de plus de 260 caractères, fichiers ouverts par un autre programme, dates, attributs.
  4. **Confinement MCP** : aucun outil ne peut sortir du dossier `--racine` (`..`, chemins absolus, liens).
  5. **Idiomes Rust** : `clone()` inutiles, emprunts, gestion d'erreurs, paniques possibles.
  6. **Dépendances** : licence compatible MIT, maintenance, `cargo audit`.
- Il rend le verdict `APPROUVÉ` ou `À CORRIGER`, avec des remarques classées en bloquant, important et détail.
- **Boucle** : 3 allers-retours au maximum avec le Développeur ; au-delà, l'Orchestrateur tranche ou demande à l'utilisateur.

### 7. Documentaliste · Haiku 5.5 · `low`
- Il met à jour le `README.md` (section « État », utilisation CLI, outils MCP), les commentaires `///` de l'API publique du cœur et le `CHANGELOG.md` (format existant : `## X.Y.Z (JJ/MM/AAAA)`).
- Il intervient après l'accord du Réflecteur, avant la release.

### 8. Release / GitHub · Haiku 5.5 · `medium`
- Il écrit les commits au format *Conventional Commits* en français (`feat: détection des déplacements`, `fix: …`, `docs: …`, `ci: …`).
- Il ouvre les PR avec `gh pr create`. La description indique ce qui change, les agents qui ont codé, testé et relu, et le résultat des tests.
- Il maintient `.github/workflows/ci.yml` (Windows : build, test, clippy, artefact) et `release.yml` (tag `v*` → archive portable `syncrust-vX.Y.Z-windows-x64.zip` avec `data\` → GitHub Release).
  - Il ajoute `cargo fmt --all -- --check` à la CI, qui ne vérifie pas encore le formatage.
  - Il remplace dans `release.yml` le chemin fixe `RECETTE_v0.1.0.html` par celui de la version publiée.
- **Garde-fous** :
  - Jamais de `push --force` sur `main`, jamais de commit de secrets ou du dossier `target/`.
  - Il pousse les branches et ouvre les PR. **La fusion sur `main` et la création d'un tag de version restent soumises à l'accord de l'utilisateur.**

---

## 3. Flux de travail d'une version

```
Utilisateur : « v0.2 = … »
   │
   ▼
[0] Orchestrateur ──► [2] Explorateur (état du code)
   │
   ▼
[1] Architecte ──► docs/ARCHITECTURE.md mis à jour ──► validation par l'utilisateur
   │
   ▼
[0] Découpage en tâches
   │
   ├──► [3] Dev A (feat/…, cœur)   ─┐
   ├──► [3] Dev B (feat/…, CLI)    ─┼──► [4] Testeur
   └──► [3] Dev C (feat/…, MCP)    ─┘        │
                                             ▼
                                   [6] Réflecteur (contexte vierge)
                                        │            │
                                  À CORRIGER      APPROUVÉ
                                        │            │
                                  retour [3]         ▼
                                       [8] PR ► CI Windows verte ► artefact
                                                     │
                                                     ▼
                                       [5] Recetteur MCP (sous Windows)
                                                     │
                                                     ▼
                                       [7] Documentaliste (README, CHANGELOG)
                                                     │
                                                     ▼
                         accord de l'utilisateur ► merge ► tag vX.Y.Z ► Release portable
```

---

## 4. Récapitulatif des modèles et de l'effort

| Modèle | Utilisé pour | Pourquoi |
|--------|--------------|----------|
| **Fable 5.2** | Option pour l'Architecte sur une évolution lourde du moteur | Raisonnement maximal, mais cher : à réserver |
| **Opus 5.5** | Orchestrateur, Architecte, Réflecteur | Décisions, conception et relecture, là où une erreur peut détruire des fichiers |
| **Sonnet 5.5** | Développeurs, Testeur, Recetteur MCP | Bon rapport qualité/coût pour écrire du code et dérouler des tests |
| **Haiku 5.5** | Explorateur, Documentaliste, Release | Tâches mécaniques, rapides, répétitives |

| Effort | Quand |
|--------|-------|
| `low` | Recherche, documentation |
| `medium` | Code CLI/MCP, tests, recette, opérations Git |
| `high` | Orchestration, relecture, code du cœur (`plan`, `executer`, `etat`, `garde`, `comparaison`) |
| `xhigh` | Conception d'architecture |
| `max` | Jamais par défaut ; seulement pour un bug de perte de données que `high` n'a pas résolu |

---

## 5. Règles communes à tous les agents

1. **Langue** : tout en français, identifiants compris, comme le code existant.
2. **Rust** : édition 2021, MSRV 1.75 (`rust-version` du workspace), dépendances déclarées dans `[workspace.dependencies]`.
3. **Aucune tâche n'est terminée** tant que fmt, clippy et les tests ne passent pas.
4. **Un agent = une tâche = une branche.** Pas de modification hors du périmètre confié.
5. **Les données de l'utilisateur sont sacrées** : aucun test ni aucune recette ne vise un dossier réel ; on utilise `tempfile` ou le dossier racine MCP.
6. **En cas de doute sur le périmètre**, l'agent s'arrête et pose la question à l'Orchestrateur plutôt que d'improviser.
7. **Traçabilité** : chaque PR indique quel agent a codé, testé, relu et recetté.

---

## 6. Modèle de consigne envoyée à un sous-agent

```markdown
## Tâche : <titre>
**Agent** : Développeur Rust · Sonnet 5.5 · effort high (module du cœur)
**Branche** : feat/<nom>
**Version visée** : v0.X
**Contexte** : <2-3 phrases, renvoi à docs/ARCHITECTURE.md §x>
**Fichiers concernés** : crates/syncrust-core/src/<...>.rs
**Interfaces à respecter** :
    pub fn comparer(gauche: &Entree, droite: &Entree, tolerance: &Tolerance) -> EtatComparaison;
**Critères d'acceptation** :
- [ ] ...
- [ ] La simulation ne modifie rien sur le disque
- [ ] Le garde-fou s'applique toujours
**Validation** : cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
**À rendre** : résumé des changements + sortie de cargo test + nouvelles lignes de TESTS_vX.Y.md
```
