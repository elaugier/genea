# ADR 0001 — Workspace hexagonal pragmatique

- Statut : accepté
- Date : 2026-11-11

## Contexte

Le projet doit rester utilisable et compréhensible pendant des années, avec des
données généalogiques vérifiables. Les choix de stockage, de fournisseur de
modèle et d'interface vont probablement changer. Un couplage direct entre le
domaine et SQLite, un SDK de modèle ou Ratatui rendrait ces remplacements
coûteux et favoriserait les fuites de logique métier dans les adaptateurs.

En même temps, une architecture hexagonale « pure » multiplie les ports, les
adaptateurs et les conversions pour un MVP mono-utilisateur. Le coût doit
rester proportionné.

## Décision

Organiser le workspace en couches explicites, avec des dépendances dirigées
vers le domaine :

```text
genea-domain
   ^
genea-storage-api     genea-ai-api
   ^                     ^
adaptateurs           fournisseurs
   ^                     ^
   +-- genea-application+
             ^
       genea-orchestrator
          ^          ^
      genea-tui   genea-web
          ^          ^
          +-- genea-cli
```

- `genea-domain` ne dépend ni de SQLite, ni du réseau, ni d'une interface.
- Les contrats de stockage et de modèle vivent dans des crates d'API séparés.
- `genea-application` orchestre le domaine et les contrats ; il ignore Axum,
  Ratatui et les implémentations concrètes.
- Les interfaces sont des adaptateurs d'entrée qui appellent les mêmes
  services.
- Les conversions entre entités de domaine et vues applicatives sont
  explicites.

Le workspace reste pragmatique : pas de bus d'événements générique, pas de
conteneur d'injection, pas d'abstraction pour chaque fonction. Un trait
n'existe que s'il existe au moins une implémentation réelle ou une suite de
conformance utile.

## Conséquences

Positives :

- le domaine est testable sans base ni réseau ;
- un fournisseur de stockage ou de modèle peut être remplacé sans toucher aux
  interfaces ;
- les tests de conformance partagés vérifient les contrats ;
- les dépendances lourdes (Axum, Ratatui, `reqwest`) restent confinées aux
  adaptateurs.

Négatives :

- davantage de crates et de conversions ;
- certaines opérations traversent plusieurs couches pour un gain modeste ;
- la discipline des dépendances doit être vérifiée à la revue.

## Alternatives écartées

- **Application monolithique** : plus rapide à démarrer, mais couple le domaine
  aux choix techniques et rend les tests d'intégration obligatoires.
- **Architecture hexagonale exhaustive** : ports pour chaque détail, coût de
  maintenance injustifié à cette échelle.
