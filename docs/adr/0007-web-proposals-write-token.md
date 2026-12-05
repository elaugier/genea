# ADR 0007 — Écritures web via propositions et jeton local

- Statut : accepté
- Date : 2026-11-13
- Complète l'[ADR 0006](0006-read-only-loopback-web.md), qui reste valide pour
  tout le reste de l'interface.

## Contexte

L'ADR 0006 a livré une interface web strictement locale et en lecture seule,
en reportant toute écriture sur la TUI et la CLI. La contrepartie est un
circuit de confirmation incomplet au navigateur : une proposition créée par
l'assistant doit être tranchée ailleurs.

L'ADR 0006 exigeait explicitement, pour toute écriture web future, un contrôle
d'accès, une protection CSRF et un nouvel ADR : c'est ce document.

## Décision

Le navigateur peut **proposer** et **décider**, jamais appliquer :

- `POST /api/proposals` enregistre une proposition (actor `web:browser`) ;
- `POST /api/proposals/{id}/accept` et `.../reject` tranchent une proposition
  en attente, avec l'actor humain de l'approbation ;
- aucune route d'édition n'applique une mutation directement : l'acceptation
  déclenche le même circuit applicatif que la TUI
  (`Application::accept_proposal`), avec confirmation humaine explicite et
  audit complet ;
- **exception assumée** : les imports de fichiers
  (`POST /api/files/gedcom/apply` et `POST /api/files/backup/apply`) écrivent
  directement, hors circuit de propositions. Ils sont déclenchés par
  l'utilisateur en deux étapes (aperçu sans écriture, puis confirmation),
  exigent le jeton d'écriture et sont audités avec l'acteur technique de
  l'import ; ils ne produisent ni proposition ni décision rejetable. Une
  sauvegarde préalable reste le moyen de revenir en arrière ;
- l'acceptation d'une proposition de purge définitive exige en plus le mot
  `PURGER`, transmis avec la décision et jamais lu dans la proposition.

L'accès reste régi par ADR 0006 (adresses loopback uniquement, `Host` et
`Origin` vérifiés, CSP, `nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy`,
`Cache-Control: no-store`), auquel s'ajoute :

- **Jeton d'écriture** : une valeur aléatoire par instance de serveur, servie
  par `GET /api/write-token` (même origine seulement, conformément à la
  same-origin policy) et exigée dans l'en-tête `X-Genea-Write` de toute
  requête mutante, comparée en temps constant ;
- **Origine** : un site tiers ne peut ni lire le jeton (same-origin policy),
  ni envoyer de requête cross-origin valide (contrôle `Origin` d'ADR 0006) ;
- **Contre-mesure CSRF supplémentaire** : toute écriture exige un en-tête
  personnalisé qu'un formulaire HTML inter-site ne peut pas produire ;
- **Périmètre** : seules les mutations du registre applicatif existant
  (personnes, relations, événements, sources, assertions) sont acceptables.

## Alternatives écartées

- **Écritures directes** (`POST /api/people`) : contourne la confirmation
  humaine, contraire au modèle de l'application.
- **Authentification par mot de passe** : indispensable pour un service
  exposé au réseau, superflu pour un serveur loopback single-utilisateur ; le
  jeton aléatoire et les contrôles d'en-tête couvrent la menace résiduelle.
- **Maintien de la lecture seule intégrale** : réduit la valeur de
  l'interface : la décision finale, étape centrale du modèle, resterait
  exilée dans le terminal.

## Conséquences

Positives :

- le circuit propositions → décision humaine est complet dans le navigateur ;
- pas de session, pas d'authentification persistante, jeton régénéré à chaque
  démarrage ;
- audit distinguant toujours le proposant (`web:browser`, `ai:…`,
  `extension:…`) de l'approbateur humain.

Négatives :

- un processus local malveillant du même utilisateur peut lire le jeton et
  proposer : la même limite valait déjà pour la TUI, la CLI et l'API de
  lecture ;
- le périmètre des mutations acceptables doit évoluer explicitement, route
  par route.
