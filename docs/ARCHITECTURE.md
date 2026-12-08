# Architecture de SyncRust

## Enchaînement d'une exécution (`moteur::lancer_avec_options`)

`lancer` et `lancer_avec` appellent `lancer_avec_options` avec les options par défaut (instantanés autorisés, aucun coffre, aucun confinement). Aux valeurs par défaut du profil, l'enchaînement est celui de la v0.2 : chaque point d'accroche v0.3 ne fait rien.

```
profil TOML
  │  1. journal « Début »
  │  2. développement des variables, puis Profil::verifier_coherence()       variables.rs, profil.rs
  │     et autorisations du contexte (VSS), élévation exigée                 elevation.rs
  │  3. programme « avant »                                                  programmes.rs
  │  4. connexions réseau (avant tout accès aux dossiers)                    reseau.rs  → Session
  │  5. contrôles des dossiers (existence, distincts), création de la droite
  │  6. destination non disque (archive ZIP) ouverte                         compression/, emplacement.rs
  │  7. instantanés VSS (mode « toujours », jamais en simulation)            vss.rs     → racines de lecture
  │  8. sécurité NTFS : privilèges, système de fichiers capable d'ACL        securite.rs, privileges.rs
  │  9. scan gauche (racine de lecture) et droite (disque ou archive),       scan.rs + filtre.rs
  │     filtrés pendant le parcours, puis combiner_scans
  │ 10. plan d'actions (décisions, état de base en synchro)                  plan.rs + comparaison.rs
  │ 11. garde-fous (abandon avant toute écriture)                            garde.rs
  │ 12. exécution : disque (executer_session) OU archive                     executer.rs, versions.rs, liens.rs, verrous.rs
  │     (executer_vers_emplacement)
  │ 13. état de base (synchro), compteur %AUTOINC%                           etat.rs, variables.rs
  │ 14. libération des instantanés (AVANT le programme « après »)            session.rs
  │ 15. programme « après » ; déconnexion réseau (Drop de la Session)        programmes.rs, reseau.rs
  ▼ 16. journal sous un nom unique, rapport, code de retour (0, 1, 2, 3)     journal.rs
```

Dans l'état actuel du socle (lot 0), les étapes 4, 7, 8 et les accroches de `executer_session` appellent des fonctions dont le corps est un module documenté à compléter dans les lots A à D (voir « Modules v0.3 »). Les signatures sont figées.

Règles invariantes :
- Aucune écriture disque avant l'étape 6 ; en simulation, aucune écriture du tout (seul le journal est écrit), à DEUX exceptions voulues et explicites dans le profil : un programme « avant » ou « après » dont `executer_en_simulation` est vrai (il s'exécute, donc peut écrire), et le compteur `%AUTOINC%` si `autoinc.incrementer_en_simulation` est vrai (le fichier `.autoinc` est mis à jour).
- Les dossiers gauche et droite ne sont ni identiques ni imbriqués : contrôle fait AVANT toute création de dossier, même si la droite n'existe pas encore (chemins absolus normalisés).
- Aucune écriture ni suppression (copie, création de dossier, mise en version) à travers un lien symbolique ou un point de réanalyse situé SOUS la racine du côté concerné : l'action est refusée et signalée en erreur (« chemin traversant un lien : … »). La racine elle-même peut être un lien.
- L'état de base n'est jamais effacé par une lecture : `Etat::charger` renvoie `None` si le couple de dossiers diffère, et l'ancien fichier n'est remplacé que par une exécution réelle.
- Une copie passe par `<nom>.syncrust.tmp` puis renommage : jamais de fichier à moitié copié.
- Le scan ignore toujours les dossiers de versions `$SRV$` et les fichiers `*.syncrust.tmp`.
- Le journal est écrit même quand l'exécution échoue avant le scan (développement des variables refusé, motif invalide, dossier absent) : la dernière ligne est « Fin (échec) ».
- Les règles d'attributs (temporaires, système, dossiers cachés ou système) sont jugées côté par côté pendant le parcours, mais le scan remonte la liste des éléments écartés (`ResultatScan::ecartes_attributs`) et `retirer_ecartes_par_attributs` les retire des DEUX cartes (comme `filtrer_tailles`), un dossier écarté entraînant tout son contenu : un fichier qui prend l'attribut d'un seul côté n'est donc pas vu comme supprimé (sa copie de l'autre côté n'est pas supprimée en synchro).
- Aucune écriture à la racine d'un côté lue dans un instantané : la lecture se fait dans l'instantané (`Session::racine_lecture_gauche` / `racine_lecture_droite`), l'écriture toujours dans le dossier réel du profil.
- Le nom du journal est unique : horodatage du début de l'exécution, suffixe ` (n)` en cas de collision ; un journal existant n'est jamais écrasé (`Journal::ecrire_fichier_unique`).
- Un dossier qui contient des éléments écartés (filtre, attributs, taille) n'est pas supprimé comme « orphelin vide » : il est conservé sans erreur ni avertissement répété (`Entree::contient_ecartes`).
- Aucun `println!` dans `syncrust-core` : tout passe par `Journal` et `Rapport`.

## Crates

| Crate | Rôle |
|---|---|
| `syncrust-core` | moteur, sans interface |
| `syncrust-cli` | binaire `syncrust` (`run`, `plan`, `init`, relance élevée, commande de secrets) ; `plan` utilise `developper_profil_verifie` comme le lancement réel (erreur claire si le développement est trop profond) |
| `syncrust-mcp` | serveur MCP de test, confiné à `--racine` ; profils avec programmes refusés sauf `--autoriser-programmes` ; instantanés VSS refusés sauf `--autoriser-vss` ; chemins réseau refusés sauf préfixe `--racine-reseau \\hote\partage` (contrôle lexical) ; liens : le dernier composant n'est pas suivi par `syncrust_supprimer`, cibles confinées à la racine ; coffre toujours sous `<racine>` ; réponses et erreurs de TOUS les outils sans chemin absolu de la racine (chemins explicites via `relatif`, puis filet `assainir_valeur` qui remplace toute occurrence de la racine, y compris `\\?\`, dans les chaînes renvoyées ; `syncrust_version` renvoie `racine = "."` ; journaux sur disque inchangés) ; `nom_archive` développé, figé, nom simple ; `gauche`, `droite` et `dossier_etat` sont développés puis FIGÉS (chemins résolus, aucun `%` restant) ; `inclusions`, `exclusions` et `versions.exclusions` sont développées puis figées elles aussi (valeurs développées sans environnement) ; un profil dont un chemin, un filtre ou un argument de programme se développe différemment avec et sans environnement est refusé (« variables d'environnement interdites dans un profil MCP ») |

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

## Invariants v0.3

Ils s'appliquent dès que l'option correspondante est activée ; aux valeurs par défaut, rien ne change.

**Instantanés VSS**
- Contexte non persistant, sans writers, libéré automatiquement : si le processus meurt, Windows supprime l'instantané. Jamais d'instantané orphelin.
- Aucun instantané en simulation ni pour `plan`. On lit dans un instantané, on n'y écrit jamais. Libération avant le programme « après ».
- Règle critique : la date posée sur la destination est celle du contenu réellement lu (instantané), lue AVANT la copie (`ContenuCopie.mtime`).
- Chemin réseau ou volume non pris en charge : un avertissement, puis lecture directe.
- Règle du code de retour : avec `verrous.vss = "toujours"`, si le VSS n'a pas pu être activé (non autorisé, non élevé, fournisseur en erreur, volume non couvert), en exécution réelle, l'avertissement est ajouté à `rapport.avertissements` (code de retour 1) en plus du journal (`Instantanes::avertissements_demarrage`). En `si_verrouille`, en simulation et pour `plan`, rien ne change : journal seulement, code 0 (comme les autres avertissements du plan, par ex. lecture seule protégée).
- La lecture de sauvegarde (`SeBackupPrivilege`) ne contourne pas un verrou de partage ; elle ne règle que l'accès refusé.

**Liens**
- La règle v0.2 est maintenue : jamais d'écriture ni de suppression À TRAVERS un lien.
- Remplacer ou supprimer un lien n'agit que sur le lien (`remove_file` ou `remove_dir`), jamais sur sa cible, jamais `remove_dir_all`.
- `suivre` n'est permis que du côté lu et refusé en synchro. Un lien d'un côté face à un élément réel de l'autre donne un conflit.
- Anti-récursion : cible sous la racine, cible contenant la racine ou chevauchant un lien déjà suivi ignorée avec avertissement ; profondeur limitée à 64 liens suivis. Les liens ne sont jamais mis en version.
- Un lien physique n'est créé que vers un fichier de la destination déjà copié ou à jour, par `<nom>.syncrust.tmp` puis renommage.

**Sécurité NTFS**
- Appliquée au temporaire AVANT le renommage : le fichier final n'est jamais visible avec de mauvais droits. Échec de la DACL : destination inchangée, erreur.
- Système de fichiers sans ACL persistantes, ou premier `ERROR_NOT_SUPPORTED` : un seul avertissement, copie d'ACL désactivée pour la suite. Propriétaire, groupe ou SACL sans privilège : déclassement avec un avertissement, puis DACL seule.
- Jamais d'ACL modifiée sur les racines, ni sur la source en sauvegarde et miroir.

**Archives ZIP**
- Une archive existante n'est jamais modifiée sur place : reconstruction dans `<nom>.zip.syncrust.tmp`, relecture et vérification, renommage atomique. Erreur ou abandon : temporaire supprimé, ancienne archive intacte.
- Marqueur SyncRust dans le commentaire d'archive : une archive sans marqueur n'est jamais remplacée ni supprimée. En mode `par_fichier`, les fichiers étrangers de la destination sont ignorés avec avertissement, jamais supprimés.
- Les noms d'entrée invalides lus dans une archive (`..`, chemin absolu, lecteur) ne sont jamais interprétés.

**Réseau et secrets**
- Connexion temporaire (`CONNECT_TEMPORARY`), jamais `CONNECT_UPDATE_PROFILE` ; on ne déconnecte que ce qu'on a créé. Un échec de connexion arrête l'exécution avant le scan (journal écrit).
- Le mot de passe n'apparaît jamais dans le journal, le rapport, les messages d'erreur ni la sortie MCP. `Secret` : `Debug` masqué, effacement à la libération (`zeroize`), pas de `Serialize`. `SYNCRUST_MOT_DE_PASSE_MAITRE` (et l'ancien nom `SYNCRUST_MOT_DE_PASSE`) sont retirées de l'environnement des programmes « avant » et « après ».
- Le profil ne contient jamais un mot de passe, seulement le NOM d'une entrée du coffre.

**Élévation**
- Relance élevée seulement par la CLI, dans une console interactive. Jamais depuis le serveur MCP ni une exécution non interactive : échec clair. Le programme « avant » ne s'exécute pas si l'élévation est refusée.

## Profil v0.3 (`profil.rs`)

Tous les champs v0.3 ont une valeur par défaut qui reproduit le comportement v0.2, et ne sont pas réécrits à l'enregistrement quand ils valent leur défaut : un profil v0.2 se lit et se réécrit à l'identique. `Profil::verifier_coherence()` refuse les combinaisons contradictoires avant tout effet (appelée par le moteur après le développement des variables).

| Champ | Défaut | Rôle |
|---|---|---|
| `elevation` | `indifferent` | `indifferent`, `toujours`, `jamais` |
| `[securite]` | `copier = false` | copie propriétaire, groupe, DACL (SACL en option), comparaison de sécurité |
| `[liens]` | `ignorer` (fichiers et dossiers) | `ignorer`, `suivre`, `copier_lien` ; `corriger_cible`, `ignorer_jonctions_systeme`, `liens_physiques` |
| `[verrous]` | `essais = 0`, `vss = non` | nouvelles tentatives, `vss` (`non`, `si_verrouille`, `toujours`), `lecture_sauvegarde` |
| `[reseau.gauche]`, `[reseau.droite]` | absents | identifiant, ordre d'essai, identité courante, déconnexion |
| `[secrets]` | `fichier_cle` | protection du coffre : fichier-clé ou mot de passe maître |
| `[compression]` | `aucune` | `par_fichier` ou `unique` ; niveau, chiffrement AES, nom de l'entrée du coffre, `nom_archive`, extensions non compressées |

## Modules v0.3 (`syncrust-core/src/`)

Chaque module garde un noyau pur, testé sous Linux, et isole l'accès à l'API Windows (code `unsafe` réservé à ces fichiers, `// SAFETY:` obligatoire).

- **`session.rs`** : `OptionsLancement` (interactivité, coffre, confinement, autorisations VSS et réseau) et `Session`, qui vit le temps d'une exécution. Elle possède les connexions réseau, les instantanés VSS et les capacités de sécurité, et les libère dans l'ordre inverse de leur création, même sur erreur ou panique.
- **`privileges.rs`** : jeton du processus. `GardePrivileges` active un privilège (sauvegarde, restauration, sécurité, prise de possession, lien symbolique) le temps d'une opération et rétablit l'état précédent à sa destruction ; les gardes simultanées sont comptées. `est_eleve()` indique l'élévation ; hors Windows rien ne s'active. `win.rs` porte le reste de l'accès Windows (chemins longs).
- **`liens.rs`** (et `liens_win.rs`) : liens symboliques, jonctions et liens physiques. Noyau pur (`corriger_cible`, `decider_suivi`, `analyser_reparse`) ; identité de fichier pour détecter les cycles et regrouper les liens physiques. Le moteur n'écrit ni ne supprime jamais à travers un lien.
- **`securite.rs`** (et `securite_win.rs`) : lecture et écriture du descripteur de sécurité (SDDL), empreinte normalisée pour comparer, déclassement des composants selon les privilèges, alias des SID pour le serveur MCP, attributs Windows.
- **`verrous.rs`** : `LecteurSource`, qui lit un fichier source avec nouvelles tentatives sur un verrou, repli sur un instantané VSS, puis sur le privilège de sauvegarde ; il renvoie les messages à journaliser et la date du contenu lu. Les flux alternatifs ne sont pas copiés par la lecture de sauvegarde.
- **`vss.rs`** : instantanés de volume. Contexte non persistant, sans writers, libéré par Windows si le processus meurt ; interfaces COM décrites à la main et testées avec un faux fournisseur sous Linux ; jamais en simulation ni pour `plan`.
- **`elevation.rs`** : décision `elevation = indifferent | toujours | jamais` ; renvoie `Erreur::ElevationRequise` avant le programme « avant ». La relance avec invite UAC est faite par la CLI seule (`syncrust-cli/src/elevation.rs`).
- **`secrets.rs`** : `Secret` (affichage masqué, effacé à la libération, non sérialisable) et `Coffre` chiffré en AES-256-GCM, protégé par un fichier-clé ou par un mot de passe maître (Argon2id) ; `Coffre::en_memoire` pour les tests.
- **`reseau.rs`** : chemins `\\hote\partage`, algorithme de connexion (identifiant du coffre, identité courante) sur un trait `Connecteur` (WNet sous Windows, faux en test). Connexion temporaire, fermée à la destruction de la `Connexion` ; une connexion existante n'est JAMAIS fermée (ni en simulation, ni pour `plan`, ni en exécution réelle, avec ou sans `ne_pas_deconnecter`) : sous un autre utilisateur que celui configuré, l'exécution s'arrête avec une erreur `Erreur::Reseau` claire (utilisateur existant cité, `net use … /delete` ou adresse IP proposés). Une seule fonction `connecter_profil`, sans paramètre de fermeture.
- **`volumes.rs`** : énumération des volumes et variables `%LABEL=…%`, `%SERIAL=…%` et voisines ; plusieurs volumes correspondants sont une erreur sauf `%IGNORE_ERR%`. `HWSERIAL` n'est pas pris en charge.
- **`emplacement.rs`** : trait synchrone `Emplacement` pour une destination qui n'est pas un dossier ordinaire (archive ZIP en v0.3, FTP/SFTP en v0.4) et `executer_vers_emplacement` ; seules les copies, créations de dossier et suppressions à droite y sont possibles.
- **`compression/`** : deux destinations ZIP, `par_fichier` (`x.ext.zip`) et `unique` (une archive dans `droite`), chiffrement AES-256 (format AE-2), marqueur SyncRust dans le commentaire d'archive, dates conservées exactement (`horodatage`). Lecture de l'archive : `lister_archive` et `lire_marqueur` (outil MCP `syncrust_lister_zip`).

## Reporté
- DPAPI pour la protection du coffre ; numéro de série matériel (`HWSERIAL`) ; copie des flux de données alternatifs en lecture de sauvegarde.
- Plus tard : base d'intégrité, delta, sauvegarde rapide, arbre de sélection, filtres temporels.
