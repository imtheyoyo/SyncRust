# Liste de tests v0.1 (OK / Échec)

| # | Test | Résultat |
|---|------|----------|
| 1 | Sauvegarde : fichier nouveau à gauche copié à droite | |
| 2 | Sauvegarde : fichier modifié à gauche écrase la droite | |
| 3 | Sauvegarde : fichier présent seulement à droite conservé | |
| 4 | Miroir : fichier présent seulement à droite supprimé | |
| 5 | Synchro 1re exécution : aucune suppression, copie dans les deux sens | |
| 6 | Synchro 2e exécution : suppression propagée via la base d'état | |
| 7 | Synchro : modifié des deux côtés = conflit signalé | |
| 8 | Tolérance 2 s et ±3600 s : fichiers considérés identiques | |
| 9 | Simulation : aucune modification sur disque | |
| 10 | Garde-fou : dossier source vide en miroir, abandon (code 3) | |
| 11 | Date de modification conservée après copie | |
