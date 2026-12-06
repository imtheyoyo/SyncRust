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
- Aucune écriture disque avant l'étape 6 ; en simulation, aucune écriture du tout (seul le journal est écrit), à DEUX exceptions voulues et explicites dans le profil : un programme « avant » ou « après » dont `executer_en_simulation` est vrai (il s'exécute, donc peut écrire), et le compteur `%AUTOINC%` si `autoinc.incrementer_en_simulation` est vrai (le fichier `.autoinc` est mis à jour).
- Les dossiers gauche et droite ne sont ni identiques ni imbriqués : contrôle fait AVANT toute création de dossier, même si la droite n'existe pas encore (chemins absolus normalisés).
- Aucune écriture ni suppression (copie, création de dossier, mise en version) à travers un lien symbolique ou un point de réanalyse situé SOUS la racine du côté concerné : l'action est refusée et signalée en erreur (« chemin traversant un lien : … »). La racine elle-même peut être un lien.
- L'état de base n'est jamais effacé par une lecture : `Etat::charger` renvoie `None` si le couple de dossiers diffère, et l'ancien fichier n'est remplacé que par une exécution réelle.
- Une copie passe par `<nom>.syncrust.tmp` puis renommage : jamais de fichier à moitié copié.
- Le scan ignore toujours les dossiers de versions `$SRV$` et les fichiers `*.syncrust.tmp`.
- Le journal est écrit même quand l'exécution échoue avant le scan (développement des variables refusé, motif invalide, dossier absent) : la dernière ligne est « Fin (échec) ».
- Les règles d'attributs (temporaires, système, dossiers cachés ou système) sont jugées côté par côté pendant le parcours, mais le scan remonte la liste des éléments écartés (`ResultatScan::ecartes_attributs`) et `retirer_ecartes_par_attributs` les retire des DEUX cartes (comme `filtrer_tailles`), un dossier écarté entraînant tout son contenu : un fichier qui prend l'attribut d'un seul côté n'est donc pas vu comme supprimé (sa copie de l'autre côté n'est pas supprimée en synchro).
- Aucun `println!` dans `syncrust-core` : tout passe par `Journal` et `Rapport`.

## Crates

| Crate | Rôle |
|---|---|
| `syncrust-core` | moteur, sans interface |
| `syncrust-cli` | binaire `syncrust` (`run`, `plan`, `init`) ; `plan` utilise `developper_profil_verifie` comme le lancement réel (erreur claire si le développement est trop profond) |
| `syncrust-mcp` | serveur MCP de test, confiné à `--racine` ; profils avec programmes refusés sauf `--autoriser-programmes` ; `gauche`, `droite` et `dossier_etat` sont développés puis FIGÉS (chemins résolus, aucun `%` restant) ; `inclusions`, `exclusions` et `versions.exclusions` sont développées puis figées elles aussi (valeurs développées sans environnement) ; un profil dont un chemin, un filtre ou un argument de programme se développe différemment avec et sans environnement est refusé (« variables d'environnement interdites dans un profil MCP ») |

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
| `[attributs]` | temporaires ignorés | règles d'attributs Windows ; `ne_pas_supprimer_lecture_seule` et `ne_pas_ecraser_lecture_seule` (voir Décisions) |
| `[copie]` | pas de vérification, 1 essai, 3 s | vérification après copie |
| `[versions]` | inactif | versionnage `$SRV$` |
| `[programme_avant]`, `[programme_apres]` | absents | programmes externes |

### Filtres (`filtre.rs`)
- Chaîne comparée : chemin relatif préfixé de `\`, séparateur `\`, dossier terminé par `\` (`\Sous\`, `\Sous\f.txt`). La racine n'est jamais filtrée.
- DOS : `*` = toute suite de caractères, `\` compris ; `?` = un caractère ; correspondance de toute la chaîne ; insensible à la casse.
- Regex : recherche non ancrée, insensible à la casse.
- Plusieurs motifs dans une entrée séparés par `/` (après développement des variables).
- Algorithme, du haut vers le bas : si `inclusions` n'est pas vide et que l'élément ne correspond à aucune ⇒ écarté (un dossier écarté n'est pas parcouru) ; sinon s'il correspond à une exclusion ⇒ écarté ; sinon retenu.
- Règle du nom (compatibilité v0.1) : un motif DOS qui ne contient aucun `\` (ex. `Archives`, `Thumbs.db`, `desktop.ini`, `*.tmp`) est aussi comparé au NOM SEUL de l'élément (dernier composant du chemin), fichier comme dossier ; `Archives` exclut donc tout dossier ou fichier nommé ainsi, à toute profondeur. Un motif contenant un `\` garde la règle du chemin complet (`temp\*.txt` ne correspond jamais, il faut `\temp\*.txt` ou `*\temp\*.txt`). Le `/` reste un séparateur de motifs : un chemin s'écrit avec `\` (ex. `\Projets\tmp\`), et un ancien motif v0.1 de type chemin écrit avec `/` (ex. `**/node_modules`) doit être réécrit (`node_modules`). Un morceau d'EXCLUSION composé uniquement de `*`, `?` et/ou `\` (`**`, `\*`, `*\*`, `\**`, `*\`…) exclurait tout ou presque : il est refusé au chargement (« exclusion n°2 : motif d'exclusion qui exclut tout : « … » »). En inclusion, `*` reste permis. Les messages d'erreur de filtre ne reproduisent JAMAIS un motif développé (il peut contenir la valeur d'une variable d'environnement) : ils donnent la position de l'entrée (« exclusion n°2 », « inclusion n°1 ») et, pour une expression régulière, la raison sans le motif. À l'exécution, chaque entrée DOS (inclusion, exclusion, exclusion de versions) qui contient un `/` donne une ligne d'avertissement au journal (« motif « docs/old » contenant « / » : interprété comme plusieurs motifs ; un chemin s'écrit avec « \ » ») ; ce n'est pas un avertissement du rapport (code de retour inchangé).

### Décisions (`plan.rs`)
Attributs de protection (tous modes, synchro comprise) : avec `ne_pas_supprimer_lecture_seule`, la suppression d'un fichier en lecture seule est sautée (propagation de suppression incluse) et le dossier qui le contient n'est pas supprimé ; avec `ne_pas_ecraser_lecture_seule`, une copie qui remplacerait un fichier existant en lecture seule de l'autre côté est sautée. Dans les deux cas, un avertissement est ajouté au plan (donc au journal). En synchro, une action sautée (remplacement ou suppression) conserve l'ANCIENNE entrée de l'état de base du fichier (comme un conflit ; s'il n'y en avait pas, aucune n'est créée) : une modification faite des deux côtés entre-temps est détectée comme conflit au passage suivant, rien n'est écrasé.

Sauvegarde et miroir : `deux_cotes` (défaut `gauche_ecrase`), `seulement_gauche` (défaut `copier`), `seulement_droite` (défaut `rien` en sauvegarde, `supprimer` en miroir), `delai_suppression_jours`. Synchro : `conflit` (défaut `signaler`). Options communes : `ne_pas_remplacer_par_vide`, `methode_lente` (hachage si taille et date égales).

### Garde-fous (`garde.rs`)
- Principal : `garde_suppression_pct` sur le total gauche + droite (défaut 100 %).
- Optionnels : suppressions à gauche / à droite (dénominateur : éléments de ce côté), remplacements à gauche / à droite (dénominateur : fichiers présents des deux côtés), copies (dénominateur : total).
- `max_erreurs` : abandon de l'exécution en cours au-delà de N erreurs.

### Versions (`versions.rs`)
- Avant de remplacer ou supprimer un fichier d'un côté versionné, il est déplacé dans `$SRV$` (dans son dossier, ou à la racine selon `emplacement`).
- Le nom de la version porte sa date de création, pour la purge (`max_versions`, puis `max_jours`). Les versions sont classées par (date, numéro ` (n)`) décroissants, sans suffixe = 1 : à la même seconde, ` (10)` est plus récent que ` (9)`.
- `$SRV$` est caché sous Windows (attribut `FILE_ATTRIBUTE_HIDDEN`, à chaque création de version : idempotent, `<racine>/$SRV$` compris avec `emplacement = racine` ; échec ignoré et porté au journal) et toujours ignoré par le scan ; un dossier `$SRV$` ou un fichier `*.syncrust.tmp` créé par l'utilisateur (côté non versionné pour `$SRV$`) est ignoré avec un avertissement au journal (« élément au nom réservé ignoré : … »).

### Exécution (`executer.rs`)
- Copie d'un fichier en lecture seule : la lecture seule est retirée du temporaire pour poser la date, puis rétablie sur la destination ; une destination en lecture seule peut être remplacée (si `ne_pas_ecraser_lecture_seule` est faux).
- Miroir : un dossier orphelin que la suppression ne peut pas vider (contenu exclu ou ignoré, p. ex. `x.db-wal`) est conservé ; simple ligne de détail au journal, ni erreur ni avertissement. Toute autre erreur (accès refusé…) reste une erreur.

### Programmes (`programmes.rs`)
- Arguments avec variables développées. Non exécutés en simulation sauf `executer_en_simulation`.
- « Avant » : `codes_acceptes` (`0, 1, 10-50`), `abandonner_si_echec`, `delai_max_s`. Un abandon donne le code de retour 3.
- « Après » : `quand` = `succes`, `echec` ou `toujours` ; variables `%PROFILEFAILED%` et `%RUNRESULT%` disponibles.

### Variables (`variables.rs`)
`%NOM%` développé dans `gauche`, `droite`, filtres et arguments des programmes. Ordre : variables d'environnement, variables du profil, variables internes. Une variable inconnue est laissée telle quelle. Le développement est borné (profondeur 10, 32 768 caractères de travail) : à la limite, le texte concerné est SUPPRIMÉ (jamais laissé avec un `%X%` encore développable) et la troncature est signalée. `developper_verifie` / `developper_profil_verifie` renvoient alors l'erreur « développement des variables trop profond ou trop long » ; le moteur n'utilise que ces versions (gauche, droite, dossier_etat, filtres, programmes). `Contexte::sans_environnement` désactive les variables d'environnement, `THISPATH` et `THISDRIVE` (utilisé par le serveur MCP). Le compteur `%AUTOINC%` est lu et écrit dans `<dossier_etat développé>/<nom>.autoinc` (`dossier_etat` développé SANS `%AUTOINC%`, donc le même dossier que l'état de base). Le contexte est créé une seule fois par exécution (même instant pour le programme « avant » et pour les chemins). Internes : calendaires (`DAY`, `MONTH`, `YEAR`, `YEAR2`, `DAYOFWEEK`, `DAYOFWEEKNAME`, `MONTHNAME`, `DAYOFYEAR`, `WEEKOF`, suffixes `_P`/`_N`), heure (`HOUR`, `MINUTE`, `SECOND`), `PROFILENAME`, `THISPATH`, `THISDRIVE`, `AUTOINC`. Noms de jours et de mois en anglais sur 3 lettres.

## Reporté
- v0.3 : ACL NTFS, liens et jonctions (copie comme lien), fichiers verrouillés et VSS, chemins réseau avec identifiants.
- Plus tard : base d'intégrité, delta, sauvegarde rapide, arbre de sélection, filtres temporels.
