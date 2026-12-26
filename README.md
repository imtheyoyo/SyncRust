# SyncRust

Programme de sauvegarde et de synchronisation de fichiers écrit en Rust, pour Windows 11 x64.
Application **portable** : tout (profils, journaux, thèmes, langues) vit dans le dossier `data\` à côté de l'exécutable.

## État

Version **0.5** (non publiée) — planification, veille, journaux et notifications, en plus de tout ce qui suit :
- tâche du Planificateur de tâches de Windows pour un profil (`syncrust planifier`), avec diagnostic, réparation et signalement des exécutions manquées ;
- résident `syncrust veille` : déclencheurs périodique, changements de fichiers, insertion d'un disque ou d'une clé USB, raccourci clavier, démarrage ou arrêt d'un programme ; lancement possible à l'ouverture de session ;
- notifications de fin d'exécution : toasts Windows, webhooks, e-mail avec le journal joint ;
- journal structuré (JSON Lines) et page HTML autonome par défaut, texte en option, rotation ;
- jamais deux exécutions simultanées d'un même profil ; durée maximale ; arrêt propre par Ctrl+C.

Un profil sans section nouvelle s'exécute comme en v0.4 ; seul le format de journal par défaut change (voir « Journaux (v0.5) »).

Version **0.4** — emplacements distants, en plus de tout ce qui suit :
- `gauche` ou `droite` peut être une URL `ftp://`, `ftpes://` (TLS explicite), `ftps://` (TLS implicite) ou `sftp://` : sauvegarde, miroir et synchronisation entre un dossier local et un serveur, ou entre deux serveurs (voir « Emplacements distants (v0.4) ») ;
- transferts sûrs (jamais de fichier tronqué), reprise après coupure, dates conservées, clés d'hôte SFTP mémorisées ;
- un profil sans URL se comporte exactement comme en v0.3.

Version **0.3** — Windows avancé, en plus du moteur complet de la v0.2 :
- liens symboliques, jonctions et liens physiques (ignorés, suivis ou recopiés) ;
- copie de la sécurité NTFS (propriétaire, groupe, DACL, SACL) ;
- fichiers verrouillés : nouvelles tentatives, instantanés VSS, lecture avec le privilège de sauvegarde ; relance en administrateur ;
- partages réseau (`\\hote\partage`) avec identifiants dans un coffre de secrets chiffré ; variables de volume (`%LABEL=…%`, `%SERIAL=…%`) ;
- compression ZIP (un zip par fichier ou une archive unique) avec chiffrement AES-256.

Version **0.2** — moteur complet :
- profils au format TOML (un profil v0.1 reste lisible) ;
- comparaison taille + date (tolérance 2 s et ±3600 s), comparaison du contenu en option ;
- modes **sauvegarde**, **miroir** et **synchronisation** (base d'état, propagation des suppressions, résolution des conflits) ;
- décisions paramétrables (plus récent, plus grand, délai avant suppression…) ;
- filtres DOS (jokers) ou expressions régulières, inclusions/exclusions, taille min/max ;
- variables `%NOM%` (environnement, profil, dates, heure, `%AUTOINC%`) ;
- attributs Windows (temporaires, système, dossiers cachés), protection des fichiers en lecture seule ;
- garde-fous (suppressions, remplacements, copies, nombre d'erreurs) appliqués avant toute écriture ;
- vérification après copie, versions des fichiers remplacés ou supprimés dans un dossier caché `$SRV$` ;
- programmes avant/après ;
- simulation, journal texte en heure locale ; ligne de commande `syncrust` ; serveur MCP de test.

Le format complet du profil est décrit dans [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md). Les options de la v0.3 ont toutes une valeur par défaut qui reproduit la v0.2 : un profil existant ne change pas de comportement.

## Planification et veille (v0.5)

Deux façons de lancer un profil sans intervention, sans aucun service Windows :

| | Planificateur de tâches | Veille |
|---|---|---|
| Section du profil | `[planification]` (une par profil) | `[[declencheurs]]` (autant que voulu) |
| Sert à | une heure, un calendrier, l'ouverture de session | un intervalle, des fichiers modifiés, une clé USB, un raccourci, un programme |
| Commandes | `syncrust planifier`, `deplanifier`, `taches` | `syncrust veille` |
| Utilisateur déconnecté | possible (`compte`) | non |

`syncrustw.exe` est le même programme que `syncrust.exe`, sans fenêtre de console : les tâches et la veille l'utilisent. Gardez les deux exécutables dans le même dossier. Une erreur survenue avant le journal du profil (profil illisible…) est écrite dans `data\journaux\lancement_*.jsonl`.

### Planificateur de tâches

```toml
[planification]
type = "hebdomadaire"           # quotidien, hebdomadaire, mensuel, une_fois ou ouverture_session
debut = "2026-12-14T21:30"      # heure locale ; suit les changements d'heure
jours = ["lun", "jeu"]
compte = "connecte"             # connecte, mot_de_passe ou sans_mot_de_passe
rattrapage = true               # exécuter dès que possible si l'heure a été manquée
reveiller = false               # sortir l'ordinateur de la veille
secteur_seulement = false
duree_max_min = 120             # 0 : illimitée
```

Autres clés : `actif`, `fin`, `tous_les` (tous les N jours ou N semaines), `jours_du_mois` (1 à 31 ou `"dernier"`), `semaine_du_mois` avec `jours`, `mois`, `repeter_toutes_min`, `repeter_pendant_min`, `delai_ouverture_min`.

```
syncrust planifier profils\photos.toml [--compte …] [--oui]   # crée ou remplace la tâche \SyncRust\photos (…)
syncrust planifier profils\photos.toml --xml                  # montre la tâche sans l'enregistrer
syncrust deplanifier profils\photos.toml
syncrust taches                                               # liste et diagnostic
syncrust taches verifier                                      # exécutions manquées ; code 1 si un problème est trouvé
syncrust taches reparer                                       # après un changement du profil ou de lettre de lecteur
syncrust taches executer profils\photos.toml                  # lance la tâche maintenant
syncrust taches nettoyer-orphelines [--oui]
```

- **Identifiant** : `planifier` ajoute une clé `id` en tête du profil, après confirmation (ou avec `--oui`), sans toucher au reste du fichier.
- **Copie d'un profil** : une copie garde l'`id` de l'original. `planifier` et `deplanifier` la refusent tant que l'original existe, et proposent un nouvel identifiant ; la veille garde l'original actif et désactive la copie.
- **Comptes** : `connecte` n'exécute la tâche que si vous êtes connecté. `mot_de_passe` l'exécute aussi sinon : le mot de passe Windows est saisi sans écho, transmis au Planificateur et jamais enregistré par SyncRust. `sans_mot_de_passe` évite la saisie, mais sans accès aux partages réseau authentifiés.
- **Secrets** : un profil qui cite un secret ne peut être planifié ou surveillé que si son coffre est en mode `fichier_cle` ; une tâche ne peut pas saisir un mot de passe maître.
- **Diagnostic** : `ok`, `a_mettre_a_jour` (profil modifié), `modifiee` (tâche changée hors de SyncRust), `desactivee`, `chemin_obsolete` (clé USB qui a changé de lettre), `autre_installation` (tâche valide d'une autre copie de SyncRust : jamais réparée ni détournée), `illisible` (profil illisible, lecteur débranché, partage coupé, ou exécutable de la tâche absent lui aussi : jamais supprimée), `orpheline` (profil supprimé), `etrangere` (tâche d'un autre programme : jamais modifiée ni supprimée).
- **Droits** : si Windows refuse de créer le dossier `\SyncRust`, lancez une fois la commande dans une console administrateur de votre compte, ou rangez les tâches à la racine avec `[planificateur] dossier = '\'` dans `data\syncrust.toml`.

### Veille

```toml
[[declencheurs]]
type = "periodique"
toutes_les_min = 60
fenetre = "08:00-20:00"         # facultatif ; peut passer minuit
jours = ["lun", "mar", "mer", "jeu", "ven"]
inactivite_min = 0              # > 0 : seulement après N minutes sans clavier ni souris
au_demarrage = false            # une exécution dès le démarrage de la veille

[[declencheurs]]
type = "fichiers"
cotes = "gauche"                # gauche, droite ou les_deux (côtés locaux)
calme_s = 30                    # attend N secondes sans changement

[[declencheurs]]
type = "peripherique"           # au moins un des trois filtres ; jokers * et ?
etiquette = "SAUVEGARDE*"
numero_serie = "1A2B-3C4D"
delai_s = 5

[[declencheurs]]
type = "raccourci"
touches = "Ctrl+Alt+S"
interactif = true               # toast au début et invite administrateur permise

[[declencheurs]]
type = "programme"
evenement = "arret"             # demarrage ou arret
nom = "outlook.exe"
```

```
syncrust veille [--profils <motif>]…     # démarre la veille (« arreter », depuis une autre fenêtre, l'arrête proprement)
syncrust veille etat                     # profils surveillés, prochaines échéances, dernières exécutions
syncrust veille arreter
syncrust veille installer [--xml]        # tâche \SyncRust\Veille : démarrage à l'ouverture de session
syncrust veille desinstaller
```

- Les profils surveillés sont ceux de `profils\*.toml` à côté de l'exécutable (`[veille] profils` pour changer). Un profil modifié est rechargé ; un profil devenu invalide est désactivé sans arrêter la veille.
- Chaque exécution est un processus `syncrustw run` séparé. Avec `file_attente = true` (défaut), les profils s'exécutent l'un après l'autre ; arrêter la veille n'interrompt pas l'exécution en cours.
- **Fichiers** : le lancement attend `calme_s` secondes sans changement, mais au plus dix fois ce délai (une minute au moins) si un fichier est écrit en continu. Une modification faite pendant une sauvegarde est reprise par une exécution après sa fin. En synchro, une exécution qui copie des fichiers est suivie d'un passage de contrôle, qui ne copie rien en général ; si chaque passage change encore quelque chose, ils s'espacent jusqu'à une heure.
- Les données de SyncRust (`data\veille`, `data\planif`, `data\journaux`, journaux et états des profils surveillés) ne déclenchent rien, même sous un dossier surveillé.
- Un dossier surveillé absent ou un volume débranché est signalé au journal de la veille, puis surveillé de nouveau dès son retour, avec une exécution.
- **Disques échangés** : la veille retient le disque de chaque côté d'un profil (`data\veille\volumes.json`), même entre deux démarrages. Si un autre disque prend sa place, sous la même lettre, elle le signale (journal et toast), ne le surveille pas et n'exécute plus rien pour ce profil, quel que soit le déclencheur, raccourci clavier compris : un miroir y effacerait une sauvegarde. Rebranchez le bon disque, ou lancez le profil à la main (`syncrust run`, pas une tâche) pour faire accepter le nouveau, après un remplacement ou un reformatage par exemple.
  - Dossier absent au démarrage et volume encore jamais vu à cette place : il est surveillé à son arrivée, avec un avertissement, mais rien n'est exécuté avant le prochain changement.
  - Plusieurs disques en alternance : un déclencheur `peripherique` avec `etiquette` ou `numero_serie` désigne vos disques, et l'arrivée de l'un d'eux lance l'exécution. Une lettre seule ne suffit pas.
  - Un partage réseau est reconnu à son nom (`\\serveur\partage`).
- **Périphérique** : le lancement est refusé, avec un toast, si les côtés du profil sont sur d'autres lecteurs que celui qui arrive. Désignez un disque amovible par son étiquette (`droite = '%LABEL=SAUVEGARDE%Photos'`) : sa lettre peut changer.
- Un lancement impossible (profil déjà en cours ailleurs) est réessayé après 1, 2, 4, 8 puis toutes les 15 minutes, sauf pour un raccourci clavier.
- **Exécutions manquées** : la veille les cherche au démarrage, à la sortie de veille de l'ordinateur et toutes les 10 minutes, pour toutes les tâches de profil. Une exécution planifiée est manquée si rien n'a commencé dans les 12 minutes. Elle est écrite une seule fois au journal de la veille, avec un toast si le profil a `[notifications] signaler_manquees = true`. Le rattrapage reste fait par Windows (`rattrapage`).
- `installer` ne garde pas `--profils` : utilisez `[veille] profils`. `--donnees` est recopié dans la tâche s'il diffère du dossier par défaut.
- État et journaux de la veille : `data\veille\`.

### Exécution unique, durée maximale, arrêt

- Un profil déjà en cours (ligne de commande, tâche, veille ou serveur MCP) n'est jamais lancé une seconde fois : l'exécution s'arrête aussitôt avec le code 3 et le message « une exécution de ce profil est déjà en cours ».
- `duree_max_min` (ou `syncrust run --duree-max <minutes>`) et Ctrl+C arrêtent l'exécution **entre deux actions** : le fichier en cours est terminé, aucun fichier n'est à moitié copié, code 3. En synchronisation, l'état de base retient les seules actions réussies : un fichier supprimé par l'exécution interrompue puis restauré n'est pas effacé au passage suivant. Un fichier supprimé des deux côtés, ou exclu par un filtre, est oublié même si l'exécution se termine en erreur.
- `syncrust run --interactif` permet l'invite administrateur sans console (`elevation = "toujours"`) ; `--declencheur` indique l'origine portée au journal. La veille et les tâches ajoutent ces options elles-mêmes.

## Notifications (v0.5)

```toml
[notifications]
quand = "avertissement"         # toujours, avertissement (code 1 et plus) ou echec (code 2 et plus)
pas_en_simulation = true
pas_manuel = true               # rien pour une exécution lancée à la main
signaler_manquees = true

[notifications.toast]
actif = true

[[notifications.webhook]]
url = "https://ntfy.example.org/sauvegardes"
message = '{"profil":"%PROFILENAME%","resultat":"%RUNRESULT%","code":%CODE%}'
type_contenu = "application/json"
jeton_coffre = "ntfy"           # NOM d'un secret : en-tête Authorization: Bearer
essais = 2

[notifications.email]
compte = "principal"            # [smtp.principal] de data\syncrust.toml
a = ["moi@example.org"]
quand = "echec"
joindre = "zip"                 # aucun, zip (JSONL et HTML) ou html
```

- **Toasts** : Windows n'affiche que les programmes inscrits. `syncrust notifications enregistrer` écrit une seule clé, `HKCU\Software\Classes\AppUserModelId\SyncRust.Portable` ; `syncrust notifications desenregistrer` la retire. C'est la seule écriture de SyncRust dans le registre, et seulement par cette commande. Un toast n'apparaît pas pour une tâche exécutée hors de votre session.
- **Webhooks** : POST si `message` est rempli, GET sinon. `url_coffre` remplace `url` quand l'adresse contient un jeton. `jeton_coffre` exige `https://` (sauf vers `127.0.0.1`, `::1` ou `localhost`) : en `http://`, la notification échoue sans être envoyée. Quand l'adresse ou le jeton vient du coffre, la réponse d'un serveur en erreur n'est pas citée au journal, seul son statut l'est. Aucune redirection n'est suivie, et le proxy de l'environnement est ignoré.
- **E-mail** : le serveur est décrit une fois dans `data\syncrust.toml`. STARTTLS (défaut) ou TLS implicite ; jamais de repli en clair, jamais d'authentification en clair.
- **Variables** : `%PROFILENAME%`, `%RUNRESULT%`, `%CODE%`, `%MODE%`, `%DECLENCHEUR%`, `%SIMULATION%`, `%DEBUT%`, `%FIN%`, `%DUREE%`, `%COPIES%`, `%SUPPRESSIONS%`, `%OCTETS%`, `%ERREURS%`, `%AVERTISSEMENTS%`, `%CONFLITS%`, `%JOURNAL%`, `%ABANDON%`. Les variables d'environnement ne sont pas développées.
- **Un échec de notification ne change jamais le code de retour** : une sauvegarde réussie reste un succès. L'échec est écrit au journal, sans secret (adresse réduite à `https://hôte/…`).
- Essai immédiat, sans exécuter le profil : `syncrust notifications essayer <profil.toml> [--canal toast|webhook|email]`.

## Journaux (v0.5)

Chaque exécution écrit, dans `journaux\` à côté du profil, un fichier `.jsonl` (un événement JSON par ligne, au fil de l'eau) et une page `.html` autonome, sans script ni ressource externe. Le journal texte `.log` de la v0.4 n'est plus écrit par défaut.

```toml
[journal]
html = true
texte = true                    # écrit aussi le .log de la v0.4
garder_nombre = 30              # au plus 30 exécutions (0 : illimité, défaut)
garder_jours = 0                # celles des N derniers jours où il y a eu une exécution
```

```
syncrust journal <fichier|dossier|profil> [--format texte|html|json|resume] [--ouvrir]
syncrust journal purger <profil.toml>     # applique la rotation maintenant
```

La rotation est désactivée par défaut. Elle ne supprime que les journaux du profil, jamais un autre fichier.

## Configuration globale : `data\syncrust.toml` (v0.5)

Fichier facultatif, commun à tous les profils :

```
version = 1

[veille]
profils = ['profils\*.toml']      # relatifs au dossier de l'exécutable
file_attente = true               # faux : profils différents en parallèle
journal_garder_nombre = 30

[planificateur]
dossier = '\SyncRust'

[smtp.principal]
serveur = "smtp.example.org"
port = 587
securite = "starttls"             # starttls, tls ou aucune (relais local sans authentification)
identifiant = "smtp-principal"    # NOM d'un secret (syncrust secret ajouter)
expediteur = "SyncRust <moi@example.org>"
```

### Limites connues de la v0.5
- Les tâches du Planificateur et `syncrust run` ne vérifient pas quel disque est branché, contrairement à la veille : pour un disque amovible, désignez la destination par son étiquette ou son numéro de série (`%LABEL=…%`, `%SERIAL=…%`), pas par sa lettre.
- Deux disques clonés (même numéro de série) sont indiscernables pour la veille.
- La veille ne tourne que dans une session ouverte ; un volume sans lettre de lecteur n'est pas détecté.
- Une copie de très gros fichier peut dépasser `duree_max_min` : l'arrêt attend la fin du fichier. Le Planificateur coupe la tâche 15 minutes après cette durée.
- Une exécution manquée est notifiée par toast seulement, pas par webhook ni par e-mail.
- Pas d'icône dans la zone de notification (prévue avec l'interface graphique, v0.6).

Si ce fichier est illisible (faute de frappe), les profils s'exécutent quand même avec les valeurs par défaut : le fichier est ignoré en entier, aucun e-mail ne part (pas de compte SMTP), et l'exécution se termine avec un avertissement (code 1). La veille et `syncrust planifier` le refusent toujours.

## Emplacements distants (v0.4)

`gauche` et `droite` acceptent, en plus d'un chemin local, une URL `protocole://hote[:port]/chemin` :

| URL | Protocole | Port par défaut |
|---|---|---|
| `ftp://` | FTP en clair (le journal le rappelle : identifiants et données non chiffrés) | 21 |
| `ftpes://` | FTP avec TLS **explicite** (`AUTH TLS`), comme FileZilla | 21 |
| `ftps://` | FTP avec TLS **implicite** | 990 |
| `sftp://` | SFTP (SSH) | 22 |

Le chemin est celui du serveur ; `/~/dossier` désigne un dossier relatif au dossier de connexion, `%20` et les autres `%XX` s'écrivent comme dans une URL. Une URL ne contient jamais d'identifiant : `user@` et `user:mot_de_passe@` sont refusés. Les réglages vont dans une section `[distant.gauche]` ou `[distant.droite]`, selon le côté concerné ; `identifiant` est le NOM d'un secret du coffre (utilisateur et mot de passe, voir `syncrust secret`), jamais un mot de passe. Un profil dont les deux côtés sont locaux ne peut pas avoir de section `[distant.*]`.

```toml
nom = "nas"
gauche = 'D:\Documents'
droite = "sftp://nas.local/sauvegardes/documents"
mode = "sauvegarde"

[distant.droite]
identifiant = "nas"                      # NOM d'un secret du coffre
cle_privee = 'C:\chemin\id_ed25519'   # facultatif : sans clé, mot de passe du secret
phrase_cle = "nas-phrase"                # NOM d'un secret dont le mot de passe est la phrase de la clé
cle_hote = "SHA256:fVfyNgxzXCZBKguSL3kY05XfCSpsfS86KKEvQ3MUBK4"  # facultatif : empreinte imposée
premier_contact = "memoriser"            # ou "refuser" : un hôte inconnu est refusé
```

**FTP et FTPS** (`ftp://`, `ftpes://`, `ftps://`) :

```toml
nom = "ftp"
gauche = 'D:\Photos'
droite = "ftpes://ftp.example.org/photos"
mode = "miroir"

[distant.droite]
identifiant = "ftp-photos"
empreinte_certificat = "6adea0996cf8e22f64dc10550b29aa8cca6e324ab9dd816a86c1929d779f5068"  # certificat auto-signé
mode_ftp = "passif"        # ou "actif" (PORT/EPRT, port d'écoute choisi par le système)
liste = "auto"             # "auto" (MLSD si annoncé, sinon LIST), "mlsd" ou "list"
mdtm_par_fichier = true    # avec LIST : date exacte de chaque fichier par MDTM
encodage = "auto"          # "auto" (UTF-8 si annoncé), "utf8" ou "latin1"
pose_date = "auto"         # "auto" (MFMT, SITE UTIME, MDTM), "mfmt", "site_utime", "mdtm" ou "aucune"
decalage_dates_s = 0       # serveur qui donne l'heure locale : décalage en secondes
```

**Réglages communs** (valeurs par défaut indiquées) :

```toml
nom = "commun"
gauche = 'D:\Documents'
droite = "sftp://nas.local/sauvegardes"
mode = "sauvegarde"

[distant.droite]
identifiant = "nas"
delai_connexion_s = 15     # connexion et négociation
delai_operation_s = 60     # inactivité d'une commande ou d'un transfert
essais = 3                 # reconnexions après une coupure (0 : abandon immédiat)
pause_s = 5                # pause entre deux reconnexions
reprise = true             # reprise des transferts coupés
reprise_seuil_mo = 8       # taille minimale (Mio) pour reprendre d'une exécution à l'autre
traduire_noms = true       # `: * ? " < > |` et l'espace final deviennent %3A %2A %3F %22 %3C %3E %7C %20
```

Une option qui ne concerne pas le protocole du côté (`cle_privee` avec `ftp://`, `mode_ftp` avec `sftp://`, `empreinte_certificat` hors FTP chiffré…) est refusée avant tout effet. Seule l'option `identifiant` est obligatoire en SFTP ; en FTP, un `identifiant` vide désigne une connexion anonyme.

### Sécurité de la connexion
- **FTPS** : le certificat du serveur est validé par le système ; un certificat auto-signé n'est accepté que si `empreinte_certificat` (SHA-256 en hexadécimal) est donnée. Il n'existe pas de « tout accepter », et il n'y a jamais de repli en clair après `AUTH TLS`.
- **SFTP, clés d'hôte** : la clé du serveur est contrôlée avant toute authentification. À la première connexion en exécution réelle, elle est mémorisée dans `data\hotes_connus` (avertissement du rapport, donc code de retour 1 ; `premier_contact = "refuser"` l'interdit). En simulation et pour `plan`, un hôte inconnu est accepté sans rien mémoriser. Une clé qui a CHANGÉ est refusée dans tous les cas, avec les deux empreintes : si le changement est légitime, `syncrust hote oublier`. `cle_hote` impose une empreinte (`SHA256:…`, comme `ssh-keygen -lf`) : rien n'est alors mémorisé. Pour éviter le risque du premier contact, vérifiez l'empreinte avec l'administrateur du serveur : `syncrust hote verifier sftp://hote` l'affiche sans envoyer aucun identifiant.
- **SFTP, authentification** : clé privée OpenSSH (ed25519, RSA, ECDSA) ou PuTTY, chiffrée ou non (`phrase_cle`), puis mot de passe du secret s'il existe. Une clé chiffrée sans `phrase_cle`, ou une phrase fausse, est une erreur claire.
- Aucun mot de passe ni phrase de passe n'apparaît dans une URL, le journal, le rapport, un message d'erreur ou une sortie MCP.

### Comportement
- **Jamais de fichier tronqué** : un fichier est écrit sous `<nom>.syncrust.tmp`, puis renommé. Quand le serveur refuse de renommer par-dessus un fichier existant, l'ancien est d'abord mis de côté (`<nom>.ancien.syncrust.tmp`, vue comme le fichier lui-même, puis restaurée par l'exécution réelle suivante si l'échange a été interrompu). Les noms `*.syncrust.tmp` sont réservés.
- **Dates** : la date de modification est posée sur le serveur quand il le permet (SFTP ; FTP : `MFMT`, `SITE UTIME` ou `MDTM`). Sinon, SyncRust garde une table des dates à côté de l'état du profil (`<profil>.dates_distantes.json`) et le rapport porte un avertissement (« date(s) non posée(s) par le serveur distant : comparaison par la table des dates »). Un serveur sans dates fiables (LIST sans `MDTM`) est jugé identique sur la seule taille, avec un avertissement.
- **Reprise** : une coupure pendant un transfert est reprise par reconnexion (`essais`, `pause_s`) à partir de l'octet atteint, après vérification du recouvrement. Un fichier d'au moins `reprise_seuil_mo` Mio coupé définitivement est inscrit dans `<profil>.reprise.json` (entrées purgées après 30 jours) : l'exécution suivante reprend là où la précédente s'est arrêtée. Connexion perdue sans reconnexion possible : abandon, code de retour 3 ; l'état de base ne retient que les actions réussies.
- **Simulation et plan** : connexion et lecture seulement. Rien n'est écrit sur le serveur, ni dans `hotes_connus`, la table des dates, le registre de reprise ou l'état.
- **Dossier distant absent** : une gauche distante absente est refusée (« le dossier de gauche n'existe pas : <url> »), au plan comme à l'exécution, comme une gauche locale ; en synchro avec un état de base, une droite distante absente est refusée de même. Une droite absente est créée à la première écriture. Seule une absence prouvée par le serveur (FTP 550, SFTP « no such file ») compte ; tout autre refus est une erreur.
- **Versions** (`$SRV$`), `copie.verifier`, `methode_lente`, garde-fous, filtres, `versions` : comme en local. `copie.verifier` et `methode_lente` coûtent un téléchargement par fichier.
- **Noms** : un nom invalide, en collision de casse ou qui passe par un lien est ignoré avec un avertissement du rapport, et son dossier parent n'est jamais supprimé comme orphelin. Les liens et éléments spéciaux distants sont toujours ignorés, des deux côtés (un fichier local du même nom n'est ni copié ni supprimé), comme un nom local intransposable sur le serveur (`100%.txt`) et son équivalent serveur. Un fichier est écrit sous le nom déjà présent sur le serveur (casse comprise). Une ligne de liste FTP non reconnue rend son dossier illisible (ignoré des deux côtés, avec un avertissement).

### Limites connues de la v0.4
- Mode actif (`mode_ftp = "actif"`) : le port d'écoute est choisi par le système (pas de plage configurable) ; le pare-feu Windows peut demander une autorisation à la première écoute.
- Une seule connexion par côté : pas de transferts parallèles.
- Pas de liens symboliques SFTP (ni `suivre`, ni `copier_lien`) : ils sont ignorés. `liens = suivre` avec une gauche distante, `copier_lien`, `liens_physiques`, `[securite]`, `[compression]` et `[reseau.*]` sur un côté distant sont refusés. `verrous.vss` exige un côté local lu.
- La lecture seule distante (permissions SFTP) est ignorée : `ne_pas_ecraser_lecture_seule` et `ne_pas_supprimer_lecture_seule` ne s'appliquent qu'aux côtés locaux.
- Deux côtés distants identiques ou imbriqués sur le même serveur sont refusés.
- TLS : `rustls` est épinglé à la version 0.23.47 (fournisseur `ring`) ; à réévaluer à chaque avis de sécurité.
- Les commandes de hachage des serveurs (`HASH`, `XSHA256`) ne sont pas utilisées.

### Hôtes connus : `syncrust hote`

```
syncrust hote lister                          # hôtes mémorisés, algorithme, empreinte, date
syncrust hote oublier "[nas.local]:22"        # clé légitimement changée
syncrust hote verifier sftp://nas.local[:22] [--oui] [--delai 15]
```

`verifier` se connecte SANS s'authentifier (aucun secret n'est lu ni envoyé), affiche l'hôte, l'algorithme et l'empreinte, et indique si la clé est déjà mémorisée (code 0), a changé (code 1, jamais mémorisée) ou est inconnue : dans une console, la question « Mémoriser cette clé ? (o/N) » est posée ; `--oui` mémorise sans question (à réserver aux scripts qui ont déjà comparé l'empreinte) ; sinon la clé n'est pas mémorisée et le code est 1. `--donnees <dossier>` change le dossier `data`.

## Options de profil de la v0.3

Les exemples ci-dessous s'ajoutent aux champs `nom`, `gauche`, `droite` et `mode` du profil ; une clé de premier niveau (`elevation`) se place avant la première section.

Une clé inconnue (faute de frappe) est ignorée mais signalée par un avertissement du journal (`profil : champ inconnu ignoré : liens.traitement`) ; `plan` et `syncrust_creer_profil` la renvoient aussi.

**Liens** (`[liens]`) : `fichiers` et `dossiers` valent `ignorer` (défaut), `suivre` (copie le contenu de la cible ; refusé en synchro) ou `copier_lien` (recrée le lien).

```toml
[liens]
fichiers = "copier_lien"
dossiers = "copier_lien"
corriger_cible = true      # réécrit les cibles absolues situées sous la racine source
liens_physiques = true     # recrée les liens physiques (sauvegarde et miroir)
```

**Sécurité NTFS** (`[securite]`) : copie de la sécurité avec les fichiers ; sans privilège, propriétaire, groupe et SACL sont retirés avec un avertissement.

```toml
[securite]
copier = true
proprietaire = true
groupe = true
dacl = true
sacl = false
comparer = true            # une sécurité seule modifiée donne une action « sécurité »
```

**Verrous et VSS** (`[verrous]`) : `vss` vaut `non` (défaut), `si_verrouille` ou `toujours` (administrateur requis).

```toml
[verrous]
essais = 3                 # nouvelles tentatives sur un fichier verrouillé
pause_s = 5
vss = "si_verrouille"
lecture_sauvegarde = true  # accès refusé : relecture avec le privilège de sauvegarde
```

**Élévation** (`elevation`, clé de premier niveau) : `indifferent` (défaut), `toujours` ou `jamais`. La CLI interactive relance l'exécution avec une invite UAC (`syncrust run --sans-elevation` l'évite) ; le serveur MCP échoue clairement, sans invite.

```toml
elevation = "toujours"
```

**Réseau** (`[reseau.gauche]`, `[reseau.droite]`) : `identifiant` est le NOM d'un secret du coffre, jamais un mot de passe.

```toml
[reseau.droite]
identifiant = "nas"
identifiant_d_abord = true
sans_identite_courante = false
ne_pas_deconnecter = false
```

SyncRust ne ferme jamais une connexion qu'il n'a pas ouverte : si le partage est déjà connecté sous un autre utilisateur que celui du coffre, l'exécution s'arrête avec une erreur claire ; fermez la connexion (`net use \\hote\partage /delete`) ou utilisez l'adresse IP du serveur.

**Secrets** (`[secrets]`) : protection du coffre, `fichier_cle` (défaut, sans saisie) ou `mot_de_passe` (mot de passe maître).

```toml
[secrets]
protection = "mot_de_passe"
```

**Compression** (`[compression]`) : `mode` vaut `aucune` (défaut), `par_fichier` (`x.ext` devient `x.ext.zip`) ou `unique` (une archive dans `droite`). Incompatible avec le mode synchro.

```toml
[compression]
mode = "unique"
nom_archive = "%PROFILENAME%.zip"
niveau = 6
chiffrement = "aes256"
mot_de_passe = "archive"   # nom d'un secret du coffre
```

Les variables `%LABEL=nom%` et `%SERIAL=1234-ABCD%` désignent un volume par son étiquette ou son numéro de série (`droite = '%LABEL=SAUVEGARDE%sauvegarde'`).

### Coffre de secrets : `syncrust secret`

```
syncrust secret ajouter nas --utilisateur sauvegarde   # le mot de passe est saisi sans écho (ou lu sur l'entrée standard)
syncrust secret lister                                 # les noms seulement
syncrust secret supprimer nas
```

Le coffre est chiffré dans `data\secrets\` à côté de l'exécutable (fichier-clé `coffre.cle`, portable). Avec `--protection mot-de-passe` (ou `--profil <profil.toml>`), il est protégé par un mot de passe maître, saisi ou lu dans la variable d'environnement `SYNCRUST_MOT_DE_PASSE_MAITRE`.

## Utilisation (CLI)

```
syncrust run  <profil.toml> [--simulation] [--duree-max <minutes>] [--journaux <dossier>] [--donnees <dossier>]
syncrust plan <profil.toml>
syncrust init <profil.toml> --gauche <dossier> --droite <dossier> --mode sauvegarde|miroir|synchro
syncrust secret ajouter|lister|supprimer …
syncrust hote lister|oublier|verifier …
syncrust planifier|deplanifier <profil.toml>
syncrust taches [lister|verifier|reparer|nettoyer-orphelines|executer <profil.toml>]
syncrust veille [etat|arreter|installer|desinstaller]
syncrust journal <fichier|dossier|profil.toml> | purger <profil.toml>
syncrust notifications essayer <profil.toml> | enregistrer | desenregistrer
```

| Code de retour | Sens |
|---|---|
| 0 | succès |
| 1 | avertissements ou conflits |
| 2 | erreurs : fichiers en erreur, profil invalide, ligne de commande |
| 3 | abandon : garde-fou, programme « avant », trop d'erreurs, connexion perdue, durée maximale dépassée, exécution annulée, profil déjà en cours |

L'échec d'une notification ne change pas ce code. Avec `verrous.vss = "toujours"`, un VSS qui n'a pas pu être activé (non élevé, non autorisé, volume non pris en charge) est un avertissement du rapport, donc code 1 ; en `si_verrouille` il reste dans le journal seulement.

## Serveur MCP (test et débogage)

`syncrust-mcp.exe --racine <dossier de test>` expose le moteur à un assistant IA via MCP (stdio).
Toutes les opérations de fichiers sont confinées au dossier racine : rien ne peut sortir de ce dossier.
Outils : `syncrust_version`, `syncrust_ecrire_fichier`, `syncrust_supprimer`, `syncrust_lister`,
`syncrust_creer_profil` (paramètre `options` pour toute option du profil), `syncrust_plan`, `syncrust_executer`,
`syncrust_etat`, `syncrust_lire_journal`, `syncrust_tester_filtre`, `syncrust_developper`.
Outils de la v0.3 : `syncrust_creer_lien`, `syncrust_lire_securite`, `syncrust_definir_securite`, `syncrust_definir_attributs`, `syncrust_verrouiller`, `syncrust_secret_definir`, `syncrust_secret_lister`, `syncrust_secret_supprimer`, `syncrust_lister_zip`.
Outils de la v0.4 : `syncrust_hotes_lister` (hôtes connus de `<racine>\data\hotes_connus`) et `syncrust_hote_oublier` (seulement l'hôte du serveur SFTP de test démarré, `[127.0.0.1]:port` ; tout autre hôte est refusé : `syncrust hote oublier` en ligne de commande) ; avec `--serveurs-test` : `syncrust_serveurs_test_demarrer`, `_etat`, `_arreter`, `_configurer` (pannes et variantes de serveur : coupure, dates, MFMT, SETSTAT…) et `_regenerer` (clé d'hôte ou certificat). Paramètres ajoutés : `repeter` de `syncrust_ecrire_fichier` (le contenu est répété N fois, borné à 64 Mio au total, pour créer de gros fichiers), `avec_temporaires` de `syncrust_lister` (affiche les `*.syncrust.tmp`, réservés et masqués sinon) et les options `distant` de `syncrust_creer_profil` (`options = {"distant":{"droite":{"identifiant":"test-sftp"}}}`).

Outils de la v0.5 :
- journaux : `syncrust_lire_journal` (paramètre `format` : `texte`, `json`, `html`, `resume`), `syncrust_journal_purger` ;
- exécution : `declencheur` et `duree_max_s` de `syncrust_executer`, `syncrust_verrou_tenir` ;
- Planificateur : `syncrust_tache_xml` et `syncrust_executions_manquees` (sans toucher à Windows) ; avec `--autoriser-planificateur` : `syncrust_planifier`, `syncrust_deplanifier`, `syncrust_taches`, `syncrust_tache_executer`, `syncrust_tache_modifier_externe`, `syncrust_taches_nettoyer` ;
- veille : `syncrust_veille_demarrer` (horloge réelle ou simulée), `_injecter`, `_avancer`, `_etat`, `_arreter` ;
- notifications : `syncrust_notifier_essai` ; avec `--serveurs-test` : `syncrust_serveurs_test_recus` (requêtes et messages reçus) ;
- `syncrust_creer_profil` : paramètres `planification`, `declencheurs`, `notifications` et `journal`.

Exemple de configuration client MCP :

```json
{"mcpServers":{"syncrust":{"command":"C:\\chemin\\syncrust-mcp.exe","args":["--racine","C:\\chemin\\_tests"]}}}
```

Options du serveur (toutes désactivées par défaut) :
- `--autoriser-programmes` : accepte les profils qui lancent des programmes.
- `--autoriser-vss` : accepte les profils qui demandent des instantanés VSS (`verrous.vss` autre que `non`) ; le serveur doit en plus être lancé en administrateur.
- `--racine-reseau \\hote\partage` (répétable) : autorise les chemins réseau sous ce préfixe pour `gauche`, `droite` et les sections `reseau`. Utiliser l'adresse IP plutôt que `localhost` pour un partage local.
- `--serveurs-test` (v0.4) : active les outils `syncrust_serveurs_test_*`. Les serveurs FTP, FTPS (implicite) et SFTP de test écoutent sur 127.0.0.1 (ports par défaut 52121, 52990 et 52222 ; un port occupé est remplacé par un port libre, que l'option `ports_libres` choisit aussi d'emblée) ; leur contenu est le dossier `serveurs_test\` de la racine, lisible et modifiable avec `syncrust_lister` et `syncrust_ecrire_fichier`. Trois comptes de test (`ftptest`, `sftptest` avec une clé ed25519 chiffrée, `sftpnue` avec une clé ECDSA) et leurs secrets (`test-ftp`, `test-sftp`, `test-sftp-phrase`, `test-sftp-nue`) sont déposés dans le coffre de la racine. Les serveurs de test ne sont jamais inclus dans `syncrust.exe`.
  Depuis la v0.5, un récepteur HTTP (webhooks, port 52080) et un récepteur SMTP (e-mail, ports 52025 en STARTTLS et 52465 en TLS) démarrent avec eux.
- `--autoriser-planificateur` (v0.5) : active les outils qui créent, lancent, modifient et suppriment des tâches dans le Planificateur de Windows, uniquement dans `\SyncRust\Tests`, 10 au plus, sans élévation ni mot de passe. `syncrust_taches_nettoyer` les supprime toutes.
- `--hote-distant <préfixe d'URL>` (v0.4, répétable) : autorise les URL distantes sous ce préfixe (protocole, hôte et port égaux, chemin préfixe composant par composant), par exemple `sftp://nas.local:22/recette`. Aucun hôte réel n'est joignable par défaut.

```json
{"mcpServers":{"syncrust":{"command":"C:\\chemin\\syncrust-mcp.exe","args":["--racine","C:\\chemin\\_tests","--autoriser-vss","--racine-reseau","\\\\127.0.0.1\\sr_test"]}}}
```

Confinement :
- `gauche`, `droite` et `dossier_etat` d'un profil (variables développées, chemins relatifs compris, qui s'entendent depuis la racine) doivent rester dans le dossier racine, sinon le profil est refusé.
- Les profils qui définissent `programme_avant` ou `programme_apres` sont refusés par tous les outils (y compris `syncrust_creer_profil` et un profil écrit avec `syncrust_ecrire_fichier`), car ils exécuteraient des commandes sur la machine. L'option `--autoriser-programmes` lève ce refus : à n'activer qu'en connaissance de cause.
- Le coffre de secrets du serveur est toujours dans `<racine>\data\secrets` ; ses outils n'affichent jamais une valeur. Les chemins renvoyés par TOUS les outils (réponses et messages d'erreur, rapport et journal de `syncrust_executer` compris) sont relatifs à la racine, avec `/` (`.` pour la racine elle-même) : le chemin absolu de la racine, qui révélerait le nom de l'utilisateur, n'est jamais renvoyé. `syncrust_version` renvoie `"racine": "."`. Les journaux écrits sur disque ne sont pas modifiés. Un partage `--racine-reseau` reste tel quel.
- `syncrust_developper` ne développe ni les variables d'environnement du serveur ni `THISPATH` / `THISDRIVE`.
- v0.4 : toute URL distante (`ftp://`, `ftpes://`, `ftps://`, `sftp://`) est refusée par défaut, dans `syncrust_creer_profil`, dans un profil écrit avec `syncrust_ecrire_fichier` et à l'exécution. `--hote-distant` autorise un préfixe ; `--serveurs-test` autorise les URL exactes des serveurs de test démarrés. Une URL avec identifiants (`user@`) est toujours refusée ; `distant.*.cle_privee` doit rester dans la racine ; `gauche` et `droite` locaux ne peuvent pas être sous `serveurs_test\`.

- v0.5, notifications : un webhook ou un e-mail ne peut joindre que les récepteurs de test démarrés (127.0.0.1, ports exacts) ; toute autre destination est refusée avant connexion. Les toasts sont permis.
- v0.5, tâches de recette : elles lancent `syncrust-mcp.exe --executer "<profil>"` avec la racine et les options de confinement du serveur (`--autoriser-programmes`, `--autoriser-vss`, `--racine-reseau`, `--hote-distant`). `--serveurs-test` n'est **pas** recopié : une tâche ne démarre aucun serveur et ne peut pas joindre les serveurs FTP et SFTP de test. Si les récepteurs HTTP et SMTP sont démarrés au moment de `syncrust_planifier`, leurs ports sont transmis (`--recepteurs-test`, toujours sur 127.0.0.1) pour que les notifications de la tâche arrivent ; s'ils changent de ports, il faut replanifier.

## Architecture

- `crates/syncrust-core` : cœur (profil, scan, comparaison, plan, exécution, état, journal), indépendant de toute interface.
- `crates/syncrust-cli` : ligne de commande, en deux exécutables : `syncrust.exe` (console) et `syncrustw.exe` (sans console).
- `crates/syncrust-mcp` : serveur MCP pour tester et déboguer les versions.
- `crates/syncrust-distant` (v0.4) : clients FTP, FTPS et SFTP, injectés dans le moteur par la CLI et le serveur MCP. Protocoles : `ftp://` (en clair), `ftpes://` (TLS explicite), `ftps://` (TLS implicite), `sftp://`.
- `crates/syncrust-serveurs-test` (v0.4) : serveurs FTP/FTPS/SFTP de test sur 127.0.0.1, utilisés par les tests et par le serveur MCP, jamais inclus dans `syncrust.exe`.
- `crates/syncrust-planif` (v0.5) : Planificateur de tâches, calendrier, exécutions manquées et moteur de la veille.
- `crates/syncrust-notif` (v0.5) : toasts, webhooks et e-mail, injectés dans le moteur.
- Interface graphique (Tauri 2 + Svelte) prévue en v0.6, séparée du cœur.

## Compilation

```
cargo build --release
cargo test
```

Les exécutables Windows sont produits par GitHub Actions (artefact `syncrust-windows-x64`). Version minimale de Rust : 1.89 (depuis la v0.4).

## Licence

MIT.
