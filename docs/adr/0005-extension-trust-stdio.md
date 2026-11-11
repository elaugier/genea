# ADR 0005 — Confiance explicite et JSON-RPC stdio pour les extensions

- Statut : accepté
- Date : 2026-11-11

## Contexte

Les extensions doivent permettre d'ajouter des outils sans recompiler
l'application. Elles peuvent enrichir l'expérience (calculs, imports,
visualisations), mais elles représentent aussi un risque : un manifeste est une
donnée fournie par un tiers, et un processus d'extension peut lire ou écrire
tout ce que l'utilisateur peut lire ou écrire.

Deux questions se posaient :

1. comment empêcher l'exécution automatique d'un manifeste non approuvé ?
2. quel protocole utiliser pour rester simple, testable et multi-langage ?

## Décision

- Un manifeste `genea-extension.toml` est chargé et validé comme une donnée ;
  le chargement ne lance aucun processus.
- Le lancement exige `TrustDecision::Approved` (ou `--approve` dans la CLI).
  La valeur par défaut est le refus.
- Le point d'entrée doit être relatif au répertoire du manifeste, ou un nom
  trouvé dans `PATH` ; les chemins absolus et `..` sont refusés. Une option
  explicite existe pour le développement et les tests, mais reste soumise à
  l'approbation.
- Le protocole est JSON-RPC 2.0, une requête/réponse JSON par ligne sur stdio.
  Méthodes : `initialize`, `tools/list`, `tools/call`, `shutdown`.
- Les permissions déclarées (`person:read`, `event:read`,
  `relationship:read`, `source:read`, `media:read`) sont vérifiées avant que
  l'hôte ne transmette des données.
- Chaque requête a un délai d'attente ; le processus enfant est tué à la
  destruction de l'hôte.
- Le protocole du MVP n'expose aucune méthode d'écriture.

## Conséquences

Positives :

- un manifeste seul est inerte ;
- le protocole est simple à implémenter dans n'importe quel langage ;
- les journaux de l'extension vont sur `stderr` et ne polluent pas le flux
  protocolaire ;
- les permissions limitent les données transmises et sont testables ;
- l'exemple `lifespan` démontre le cycle complet.

Négatives :

- le processus n'est pas isolé par le système d'exploitation : une extension
  approuvée a les privilèges de l'utilisateur ;
- les permissions sont déclaratives et ne peuvent pas empêcher une extension de
  lire des fichiers par d'autres moyens ;
- une seule requête en vol à la fois ;
- pas de signature, de registre distant ni de mise à jour automatique.

Ces limites sont documentées dans [`../security.md`](../security.md) et
[`../extension-protocol.md`](../extension-protocol.md).

## Alternatives écartées

- **Plugins dynamiques dans le processus** : performant, mais incompatible avec
  l'interdiction d'`unsafe` et beaucoup plus risqué.
- **WASM** : meilleure isolation, mais outillage et compatibilité plus lourds
  pour un MVP.
- **Exécution automatique dès la présence d'un manifeste** : inacceptable pour
  la sécurité.
