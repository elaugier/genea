# ADR 0006 — Interface web locale en lecture seule

- Statut : accepté, complété par l'[ADR 0007](0007-web-proposals-write-token.md)
  pour les propositions et décisions
- Date : 2026-11-11

> Mise à jour (2026-11-13) : l'ADR 0007 autorise la création et la décision de
> propositions depuis le navigateur, avec jeton local. Les mutations directes
> restent interdites ; le reste des décisions de cet ADR (loopback, `Host`,
> `Origin`, CSP, absence de session) reste en vigueur.

## Contexte

Une interface web facilite la consultation d'un arbre, d'une chronologie et de
sources depuis un navigateur. Elle introduit cependant une surface d'attaque :
un serveur local peut être atteint par un site web malveillant, par DNS
rebinding, ou exposé par erreur sur une interface réseau. Les écritures web
ajoutent des risques de CSRF et de perte de contrôle sur les mutations.

Le MVP a déjà une TUI et une CLI pour les écritures, ainsi qu'un circuit de
propositions confirmées par l'humain.

## Décision

Fournir un serveur Axum embarqué, strictement local et en lecture seule :

- les assets HTML/CSS/JS sont compilés dans le binaire ;
- `genea_web::serve` refuse toute adresse non loopback avant de se lier ;
- chaque requête exige un `Host` loopback (`localhost`, `127.0.0.1`,
  `[::1]`, avec port facultatif) ;
- si `Origin` est présent, son autorité doit aussi être loopback ;
- les réponses portent CSP, `nosniff`, `X-Frame-Options: DENY`,
  `Referrer-Policy: no-referrer` et `Cache-Control: no-store` ;
- les routes sont uniquement des lectures, y compris `/api/events` en
  WebSocket ;
- les écritures restent dans la TUI, la CLI et l'acceptation de propositions.

L'API expose les personnes, l'arbre SVG, la chronologie, les sources, les
propositions, la recherche, l'audit et les médias.

## Conséquences

Positives :

- aucune mutation ne peut être déclenchée depuis un navigateur ;
- pas de formulaire, pas de jeton CSRF, pas de session à gérer ;
- les protections `Host`/`Origin` réduisent le DNS rebinding et les requêtes
  cross-origin ;
- le serveur ne peut pas être exposé accidentellement sur le LAN ;
- l'interface reste simple et sans dépendance front-end externe.

Négatives :

- pas d'édition dans le navigateur ;
- pas d'authentification : un processus local peut lire l'interface ;
- les protections reposent sur les en-têtes, pas sur une isolation réseau ;
- toute future écriture web devra réintroduire authentification, CSRF et
  contrôle d'accès, et faire l'objet d'un nouvel ADR.

## Alternatives écartées

- **Serveur accessible sur le LAN** : pratique, mais expose les données et
  contourne les protections locales.
- **Interface web complète avec écritures** : coût de sécurité et de
  conception trop élevé pour le MVP.
- **Pas d'interface web** : sûr, mais ne répond pas au besoin de consultation
  visuelle.
