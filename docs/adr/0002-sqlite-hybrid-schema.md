# ADR 0002 — Schéma SQLite hybride

- Statut : accepté
- Date : 2026-11-11

## Contexte

Les données généalogiques sont hétérogènes : noms multiples, dates incertaines,
relations à rôles variables, sources, assertions et médias. Un schéma
entièrement relationnel exige de nombreuses tables et migrations dès qu'un
champ évolue. Un stockage uniquement en JSON rend les recherches et les
jointures coûteuses et fragiles.

Le stockage doit rester local, transactionnel, sauvegardable et lisible par des
outils SQL standards. Les identifiants doivent être opaques et stables.

## Décision

Adopter un schéma hybride :

- chaque entité possède une ligne dans une table principale ;
- les colonnes indexées portent l'identité, les clés de recherche, les dates et
  les jointures (`people`, `person_names`, `events`, `event_participants`,
  `relationships`, `relationship_participants`, `sources`, `assertions`,
  `media`, `media_links`) ;
- la charge complète, validée par le domaine, est stockée dans une colonne JSON ;
- les identifiants sont des chaînes opaques générées en UUIDv7 par
  l'application ;
- chaque entité porte une `revision` monotone ;
- toutes les écritures passent par un `WriteBatch { operations, audit }` validé
  dans une seule transaction SQLite ;
- SQLite est configuré en WAL, `foreign_keys = ON`,
  `synchronous = NORMAL` ;
- les migrations sont une liste ordonnée et versionnée ; une migration publiée
  n'est jamais éditée.

Les index couvrent les besoins réels du MVP : recherche de noms, participants,
dates, liens média et propositions. Aucun index n'est ajouté sans requête
correspondante.

## Conséquences

Positives :

- recherches et jointures rapides sur les champs qui en ont besoin ;
- aucun champ de domaine perdu lors d'une évolution ;
- lecture et écriture atomiques de l'entité complète ;
- sauvegarde cohérente avec l'API de sauvegarde SQLite ;
- inspection possible avec n'importe quel client SQLite.

Négatives :

- la validation du JSON est indispensable à la lecture ; un fichier modifié à
  la main peut contenir une charge invalide ;
- les requêtes sur des champs non indexés nécessitent un balayage ou une
  extraction JSON ;
- deux représentations à maintenir (colonnes et charge JSON) ;
- les contraintes relationnelles fortes sont partiellement déléguées au
  domaine.

## Alternatives écartées

- **Relationnel pur** : rigoureux, mais migrations nombreuses et rigides pour
  des dates et des noms variables.
- **JSON pur** : simple, mais recherche et intégrité insuffisantes.
- **Base orientée documents** : ajoute une dépendance et un service, alors que
  SQLite suffit à un usage local mono-utilisateur.
