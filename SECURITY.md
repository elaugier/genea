# Politique de sécurité

## Périmètre

`genea` manipule des données familiales potentiellement très sensibles, y
compris des informations sur des personnes vivantes. Le produit est conçu pour
un usage local et mono-utilisateur. Le serveur web ne doit jamais être exposé
sur un réseau sans tunnel authentifié correctement administré.

Les problèmes suivants sont dans le périmètre de sécurité :

- écriture appliquée sans confirmation humaine ;
- exposition du serveur hors boucle locale ;
- contournement des contrôles `Host`, `Origin` ou jeton d'écriture ;
- fuite de secrets, conversations ou données généalogiques dans les journaux ;
- exécution d'une extension sans décision explicite de confiance ;
- corruption ou perte de données lors d'un import, export, backup ou migration ;
- injection de chemin dans les médias, imports ou exports ;
- vulnérabilité d'une dépendance affectant les données ou l'exécution locale.

Un processus malveillant déjà exécuté avec les droits du même utilisateur est
en dehors du modèle de menace : il peut en général lire les mêmes fichiers et
observer la mémoire ou les entrées de l'utilisateur. Les protections locales
réduisent les accidents et les attaques web inter-sites ; elles ne remplacent
ni la sécurité du système ni le chiffrement de disque.

## Versions supportées

Tant que le projet n'a pas de release stable, seul le dernier commit de la
branche principale est considéré comme supporté. Après la première release,
cette section devra indiquer les versions maintenues et la durée du support.

## Signaler une vulnérabilité

Ne publiez pas de données généalogiques réelles, de clés d'API ou de fichiers
personnels dans un rapport public.

Pour l'instant, aucune adresse de divulgation dédiée n'est configurée dans ce
dépôt. Avant publication publique, le mainteneur doit ajouter ici une adresse
ou un formulaire de contact sécurité. En attendant, ouvrez un rapport privé par
le canal de sécurité de la plateforme d'hébergement si elle en propose un, ou
contactez directement le mainteneur.

Un bon rapport contient :

1. la version ou le hash de commit ;
2. le système d'exploitation ;
3. une reproduction minimale avec des données fictives ;
4. l'impact attendu ;
5. les fichiers de configuration pertinents **après suppression des secrets**.

## Réponse

Le mainteneur devrait accuser réception, évaluer l'impact, préparer un correctif
et coordonner la publication avec le rapporteur. Les délais précis doivent être
définis lorsque le canal officiel sera configuré.
