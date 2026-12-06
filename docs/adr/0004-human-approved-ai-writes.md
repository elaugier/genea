# ADR 0004 — Écritures de l'IA uniquement sous forme de propositions

- Statut : accepté, complété par l'[ADR 0007](0007-web-proposals-write-token.md)
  pour la création et la décision de propositions depuis le navigateur
- Date : 2026-11-11

## Contexte

Un modèle de langage peut produire des informations plausibles mais fausses :
confusion de personnes, dates inventées, relations erronées. Une écriture
automatique dans une base généalogique dégraderait la confiance dans les
données et serait difficile à auditer. Pourtant, l'assistant doit pouvoir
préparer des créations et des corrections utiles.

Le produit est explicitement « conversation-first », mais les données doivent
rester vérifiables et contrôlées par l'humain.

## Décision

Séparer les outils de lecture et les outils d'écriture :

- `person.search`, `person.get`, `tree.render`, `timeline.render` s'exécutent
  immédiatement ;
- `person.create`, `relationship.create`, `event.create`, `source.create`,
  `source.attach` construisent une `ProposedMutation` et l'insèrent dans le
  magasin de propositions avec le statut `pending` ;
- aucun outil d'écriture ne reçoit d'accès direct au dépôt ;
- l'acceptation passe par `Application::accept_proposal`, qui applique la
  mutation via les services métier normaux ;
- l'audit de l'acceptation porte l'acteur
  `<approbateur>-approved:<proposer>:<proposal_id>` — l'approbateur est
  nommé, pas un `user` anonyme ;
- le rejet ne modifie aucune entité et conserve la trace de la décision ;
- l'interface web ne peut pas appliquer de mutation directe ; depuis l'ADR
  0007, elle peut créer et décider des propositions ; la TUI et la CLI le
  peuvent aussi.

Une proposition est persistée, donc survit à un redémarrage et reste
consultable.

## Conséquences

Positives :

- aucune donnée généalogique n'est modifiée par un modèle sans geste humain ;
- les propositions sont relisibles, comparables et auditables ;
- le pipeline complet (outils, validation, persistance, décision) est exercé
  par le fournisseur `fake` ;
- l'humain peut corriger une proposition avant de l'accepter.

Négatives :

- une interaction en deux temps, moins fluide qu'une écriture immédiate ;
- les propositions en attente doivent être gérées et nettoyées ;
- l'acceptation doit rejouer la validation du domaine ;
- un utilisateur peut approuver une proposition sans comprendre toutes ses
  conséquences.

## Alternatives écartées

- **Écriture directe avec journal d'audit** : simple, mais laisse un modèle
  corrompre la base.
- **Écriture directe avec possibilité d'annulation** : l'annulation est
  complexe et ne restaure pas la confiance.
- **Aucune écriture par l'IA** : sûr, mais rend l'assistant purement
  consultatif et n'exerce pas le circuit de proposition.
