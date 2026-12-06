# Architecture de SyncRust

## Enchaînement d'une exécution (`moteur::lancer_avec`)

```
profil TOML
  │ 1. développement des variables (gauche, droite, filtres)      variables.rs
  │ 2. programme « avant »                                        programmes.rs
  │ 3. scan gauche et droite, filtrés pendant le parcours         scan.rs + filtre.rs
  │ 4. plan d'actions (décisions, état de base en synchro)       plan.rs + comparaison.rs
  │ 5. garde-fous (abandon avant toute écriture)                  garde.rs
  │ 6. exécution (copie sûre, vérification, versions)             executer.rs + versions.rs
  │ 7. état de base (synchro), compteur %AUTOINC%                 etat.rs, variables.rs
  │ 8. programme « après »                                        programmes.rs
  ▼ 9. journal, rapport, code de retour (0, 1, 2, 3)              journal.rs
```

Règles invariantes :
- Aucune écriture disque avant l'étape 6 ; en simulation, aucune écriture du tout (seul le journal est écrit).
- Une copie passe par `<nom>.syncrust.tmp` puis renommage : jamais de fichier à moitié copié.
- Le scan ignore toujours les dossiers de versions `$SRV$` et les fichiers `*.syncrust.tmp`.
- Aucun `println!` dans `syncrust-core` : tout passe par `Journal` et `Rapport`.

## Crates

| Crate | Rôle |
|---|---|
| `syncrust-core` | moteur, sans interface |
| `syncrust-cli` | binaire `syncrust` (`run`, `plan`, `init`) |
| `syncrust-mcp` | serveur MCP de test, confiné à `--racine` |

## Profil v0.2 (`profil.rs`)

Toutes les nouvelles options ont une valeur par défaut : un profil v0.1 se lit sans changement.

| Champ | Défaut | Rôle |
|---|---|---|
| `type_filtre` | `dos` | `dos` (jokers) ou `regex` |
| `inclusions` | vide (= tout) | motifs d'inclusion |
| `exclusions` | `*.db-shm`, `*.db-wal` | motifs d'exclusion (l'exclusion l'emporte) |
| `taille_min`, `taille_max` | 0 (désactivé) | octets |
| `variables` | vide | variables utilisateur `%NOM%` |
| `[autoinc]` | inactif, 1 à 2 147 483 646 | compteur `%AUTOINC%` |
| `[decisions]` | selon le mode | voir ci-dessous |
| `[garde]` | tout désactivé | garde-fous en % et `max_erreurs` |
| `[attributs]` | temporaires ignorés | règles d'attributs Windows |
| `[copie]` | pas de vérification, 1 essai, 3 s | vérification après copie |
| `[versions]` | inactif | versionnage `$SRV$` |
| `[programme_avant]`, `[programme_apres]` | absents | programmes externes |

### Filtres (`filtre.rs`)
- Chaîne comparée : chemin relatif préfixé de `\`, séparateur `\`, dossier terminé par `\` (`\Sous\`, `\Sous\f.txt`). La racine n'est jamais filtrée.
- DOS : `*` = toute suite de caractères, `\` compris ; `?` = un caractère ; correspondance de toute la chaîne ; insensible à la casse.
- Regex : recherche non ancrée, insensible à la casse.
- Plusieurs motifs dans une entrée séparés par `/` (après développement des variables).
- Algorithme, du haut vers le bas : si `inclusions` n'est pas vide et que l'élément ne correspond à aucune ⇒ écarté (un dossier écarté n'est pas parcouru) ; sinon s'il correspond à une exclusion ⇒ écarté ; sinon retenu.
- Règle du nom (compatibilité v0.1) : un motif DOS qui ne contient aucun `\` (ex. `Archives`, `Thumbs.db`, `desktop.ini`, `*.tmp`) est aussi comparé au NOM SEUL de l'élément (dernier composant du chemin), fichier comme dossier ; `Archives` exclut donc tout dossier ou fichier nommé ainsi, à toute profondeur. Un motif contenant un `\` garde la règle du chemin complet (`temp\*.txt` ne correspond jamais, il faut `\temp\*.txt` ou `*\temp\*.txt`). Le `/` reste un séparateur de motifs.

### Décisions (`plan.rs`)
Sauvegarde et miroir : `deux_cotes` (défaut `gauche_ecrase`), `seulement_gauche` (défaut `copier`), `seulement_droite` (défaut `rien` en sauvegarde, `supprimer` en miroir), `delai_suppression_jours`. Synchro : `conflit` (défaut `signaler`). Options communes : `ne_pas_remplacer_par_vide`, `methode_lente` (hachage si taille et date égales).

### Garde-fous (`garde.rs`)
- Principal : `garde_suppression_pct` sur le total gauche + droite (défaut 100 %).
- Optionnels : suppressions à gauche / à droite (dénominateur : éléments de ce côté), remplacements à gauche / à droite (dénominateur : fichiers présents des deux côtés), copies (dénominateur : total).
- `max_erreurs` : abandon de l'exécution en cours au-delà de N erreurs.

### Versions (`versions.rs`)
- Avant de remplacer ou supprimer un fichier d'un côté versionné, il est déplacé dans `$SRV$` (dans son dossier, ou à la racine selon `emplacement`).
- Le nom de la version porte sa date de création, pour la purge (`max_versions`, puis `max_jours`).
- `$SRV$` est caché sous Windows et toujours ignoré par le scan.

### Programmes (`programmes.rs`)
- Arguments avec variables développées. Non exécutés en simulation sauf `executer_en_simulation`.
- « Avant » : `codes_acceptes` (`0, 1, 10-50`), `abandonner_si_echec`, `delai_max_s`. Un abandon donne le code de retour 3.
- « Après » : `quand` = `succes`, `echec` ou `toujours` ; variables `%PROFILEFAILED%` et `%RUNRESULT%` disponibles.

### Variables (`variables.rs`)
`%NOM%` développé dans `gauche`, `droite`, filtres et arguments des programmes. Ordre : variables d'environnement, variables du profil, variables internes. Une variable inconnue est laissée telle quelle. Internes : calendaires (`DAY`, `MONTH`, `YEAR`, `YEAR2`, `DAYOFWEEK`, `DAYOFWEEKNAME`, `MONTHNAME`, `DAYOFYEAR`, `WEEKOF`, suffixes `_P`/`_N`), heure (`HOUR`, `MINUTE`, `SECOND`), `PROFILENAME`, `THISPATH`, `THISDRIVE`, `AUTOINC`. Noms de jours et de mois en anglais sur 3 lettres.

## Reporté
- v0.3 : ACL NTFS, liens et jonctions (copie comme lien), fichiers verrouillés et VSS, chemins réseau avec identifiants.
- Plus tard : base d'intégrité, delta, sauvegarde rapide, arbre de sélection, filtres temporels.
