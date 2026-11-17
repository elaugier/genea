# ADR 0008 — Assistant conversationnel et streaming dans l'interface web

- Statut : accepté
- Date : 2026-11-13

## Contexte

L'[ADR 0007](0007-web-proposals-write-token.md) a ouvert au navigateur la
création et la décision de propositions, avec un jeton local. L'interface web
savait lire les données et proposer une personne, mais elle n'exposait ni les
autres formulaires ni la conversation. L'orchestrateur et les fournisseurs
savaient déjà diffuser des deltas (`ModelProvider::stream`,
`Orchestrator::chat_streaming`), et la CLI les affichait progressivement.

Le web ne peut pas recevoir un flux par le WebSocket existant : `/api/events`
est un canal de notifications en lecture seule, sans corrélation avec une
requête. Il faut donc un transport de réponse lié à un tour de conversation,
tout en conservant les garanties de l'ADR 0004 : le modèle ne mute jamais les
données directement.

## Décision

Ajouter `POST /api/chat`, protégé par le même jeton `X-Genea-Write` que les
autres routes mutantes :

- la requête porte `message` et, facultativement, `conversation_id` ;
- la réponse est un flux `text/event-stream` avec des événements `delta`
  (texte incrémental), puis un unique `done` (résultat sérialisé) ou `error` ;
- le tour est exécuté par `Orchestrator::chat_streaming` ; les deltas sont
  transmis par un canal interne `tokio::sync::mpsc` ;
- les outils d'écriture du modèle continuent de produire des
  `ProposedMutation` ; aucune route HTTP n'applique de mutation ;
- le routeur reçoit l'orchestrateur explicitement
  (`router_with_chat` / `serve_with_chat`). Sans orchestrateur, la route répond
  `503` et le reste de l'interface fonctionne.

Le navigateur consomme le flux avec `fetch` et `ReadableStream` (pas
`EventSource`, qui ne permet pas de POST ni d'en-tête personnalisé). La CSP
`connect-src 'self'` autorise cette requête de même origine.

Les formulaires de proposition relation/événement/source utilisent la même
route `POST /api/proposals`. Les dates y sont envoyées comme texte
(`vers 1900`, `entre 1900 et 1910`, …) et converties côté serveur par
`GenealogicalDate::parse`, seule source de vérité.

## Conséquences

- `genea-web` dépend de `genea-orchestrator` ; le CLI construit déjà cet
  orchestrateur et le transmet à `serve_with_chat`.
- Le chat écrit l'historique de conversation et peut créer des propositions ;
  il reste donc derrière le jeton, comme les autres routes mutantes.
- L'identifiant de conversation courante vit en mémoire du navigateur. Les
  messages sont en base, mais recharger la page ne reprend pas le fil affiché.
- Aucun téléversement de média n'est ajouté : stocker des octets serait une
  écriture directe, qui demande une zone de dépôt auditée et une politique de
  validation MIME/taille distincte.
- La TUI n'utilise pas encore ce flux ; elle conserve l'affichage de la
  réponse finale.

## Alternatives écartées

- **Utiliser `/api/events` pour le chat** : le WebSocket est un bus de
  notifications partagé et non corrélé aux requêtes ; y injecter des réponses
  compliquerait l'isolation entre onglets.
- **Réponse JSON non streamée** : plus simple, mais priverait le navigateur du
  bénéfice du streaming déjà implémenté côté fournisseur et CLI.
- **Écrire directement les médias depuis le navigateur** : contraire à la
  règle « propositions seulement » et sans validation de contenu.
