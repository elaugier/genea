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

Le canal officiel est le mécanisme de signalement privé de GitHub :

1. ouvrez <https://github.com/elaugier/genea/security> ;
2. choisissez « Report a vulnerability » / « Signaler une vulnérabilité » ;
3. décrivez le problème dans le formulaire privé.

Si le bouton n'est pas visible, le mainteneur doit activer *Private
vulnerability reporting* dans les paramètres de sécurité du dépôt. N'utilisez
pas une issue publique pour une vulnérabilité non corrigée.

Un bon rapport contient :

1. la version ou le hash de commit ;
2. le système d'exploitation ;
3. une reproduction minimale avec des données fictives ;
4. l'impact attendu ;
5. les fichiers de configuration pertinents **après suppression des secrets**.

## Réponse

Le mainteneur accuse réception, évalue l'impact, prépare un correctif et
coordonne la publication avec le rapporteur. Objectif initial : accuser
réception sous 7 jours et publier une première évaluation sous 30 jours, plus
rapidement lorsque des données personnelles ou une exécution de code sont en
cause.
