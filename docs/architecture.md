# Architecture

## Objectifs

`genea` est une application locale, mono-utilisateur, dont les données
généalogiques doivent rester lisibles et vérifiables longtemps après la
disparition d'un service ou d'un modèle. L'architecture privilégie donc :

1. **Un domaine indépendant** de SQLite, du réseau, du terminal et de tout
   fournisseur de modèle.
2. **Des contrats de stockage séparés par préoccupation** : données
   généalogiques, octets de médias, conversations, propositions, recherche.
3. **Une frontière nette pour l'IA** : l'assistant lit, mais ne peut écrire que
   sous forme de proposition soumise à confirmation humaine.
4. **Des composants remplaçables** : un fournisseur de stockage ou de modèle
   peut être remplacé sans modifier le domaine ni les interfaces.
5. **Un fonctionnement hors ligne par défaut** : aucune requête réseau n'est
   nécessaire avec le fournisseur `fake`, et aucun modèle n'est requis.

## Couches et dépendances

```text
genea-domain
    ^
    |  entités, IDs, dates, validation
genea-storage-api          genea-ai-api
    ^                          ^
    |                          |
genea-storage-sqlite       genea-ai-fake / genea-ai-openai
genea-media-local              |
    ^                          |
    +-------- genea-application+
                   ^
                   |
             genea-orchestrator
              ^            ^
       genea-tui      genea-web
              ^            ^
              +-- genea-cli+
```

- `genea-domain` ne dépend que de `chrono`, `serde` et `uuid` (pour les IDs).
- `genea-storage-api` et `genea-ai-api` ne connaissent pas leurs
  implémentations.
- `genea-application` orchestre le domaine, les contrats de stockage et les
  médias ; il ne connaît ni Axum, ni Ratatui, ni le fournisseur concret.
- `genea-orchestrator` dépend d'un `ModelProvider` et du registre d'outils. Il
  traduit les appels d'outils du modèle en lectures ou en propositions.
- `genea-tui`, `genea-web` et `genea-cli` sont des adaptateurs d'entrée. La
  CLI construit les mêmes objets et appelle les mêmes services.

Aucun crate n'active `unsafe` (`#![forbid(unsafe_code)]` dans les crates
concernés, `unsafe_code = "forbid"` au niveau du workspace).

## Flux d'une requête

### Lecture

```text
TUI / Web / CLI
   -> Application::person_detail / search / tree / timeline
      -> GenealogyRepository (trait)
         -> SqliteStore
            -> SQLite (WAL)
```

Les vues renvoyées (`PersonDetail`, `TreeView`, `TimelineView`) sont des
structures applicatives, pas des entités de stockage. L'interface web les
sérialise en JSON ; la TUI les rend directement.

### Écriture humaine

```text
TUI / CLI
   -> Application::create_person / create_event / ...
      -> validation du domaine
      -> construction d'un WriteBatch { operations, audit }
         -> SqliteStore::commit
            -> une transaction SQLite
               (opérations + audit, tout ou rien)
      -> publication d'un UiEvent
```

### Écriture proposée par l'IA

```text
texte utilisateur
   -> Orchestrator -> ModelProvider
      -> tool call "person.create" / "relationship.create" / ...
         -> validation et construction de ProposedMutation
            -> PropositionStore::insert_proposal
               (statut pending, auteur ai:<provider>)
   -> l'humain accepte
      -> Application::accept_proposal
         -> application via les services métier
            (audit actor <approbateur>-approved:<proposer>:<proposal_id>)
```

Les outils de lecture (`person.search`, `person.get`, `tree.render`,
`timeline.render`) s'exécutent immédiatement. Les outils d'écriture ne
produisent jamais de mutation directe.

### Conversation et streaming

```text
Orchestrator::chat_streaming
   -> ModelProvider (capacité streaming ?)
      -> stream : TextDelta / ToolCall / Completed
         -> deltas relayés à l'appelant
         -> appels d'outils exécutés comme en mode complet
   -> génération complète (generate) si le streaming est désactivé
```

L'orchestrateur choisit `ModelProvider::stream` quand la capacité `streaming`
est déclarée, et retombe sur `generate` sinon. Les appels d'outils fragmentés
sont réassemblés avant exécution. La CLI et l'interface web affichent les
deltas progressivement ; la TUI affiche la réponse finale une fois le tour
terminé. Le web relaie les deltas en server-sent events depuis
`POST /api/chat`.

## Workspace

| Crate | Contenu |
| --- | --- |
| `genea-domain` | `Person`, `Event`, `Relationship`, `Source`, `Assertion`, `Media`, dates, IDs, erreurs |
| `genea-storage-api` | traits `GenealogyRepository`, `MediaStore`, `ConversationStore`, `ProposalStore`, `SearchProvider`, `EmbeddingStore` optionnel ; pagination ; suites de conformance |
| `genea-storage-sqlite` | schéma hybride, migrations, transactions, audit, requêtes, sauvegarde |
| `genea-media-local` | magasin local adressé par contenu |
| `genea-ai-api` | `ModelProvider`, capacités, messages, outils, streaming, formats de sortie |
| `genea-ai-fake` | moteur de règles déterministe pour tests et démonstration |
| `genea-ai-openai` | adaptateur HTTP `/chat/completions` |
| `genea-application` | services, commandes, propositions, arbre, chronologie, export, import GEDCOM |
| `genea-orchestrator` | boucle de chat, registre d'outils, propositions |
| `genea-extensions` | manifestes, permissions, décision de confiance, hôte stdio |
| `genea-tui` | interface Ratatui/Crossterm |
| `genea-web` | Axum, assets embarqués, API JSON, WebSocket, chat SSE, protections locales |
| `genea-cli` | binaire `genea`, chargement de configuration, commandes |
| `tests/e2e` | parcours complet : démo, chat, proposition, export, média, sauvegarde |
| `extensions/examples/lifespan` | extension d'exemple et ses tests |

## Stockage

### Schéma hybride

Chaque entité est représentée par une ligne dont les colonnes indexées
portent l'identité, les clés de recherche et les jointures, tandis que la
charge complète, validée par le domaine, est stockée en JSON. Ce compromis
permet :

- des index SQL classiques pour les noms, dates, participants et liens ;
- aucune perte de champ lors de l'évolution du domaine ;
- une lecture/écriture atomique de l'entité complète ;
- des migrations explicites, sans reconstruire tout le modèle relationnel.

Le schéma initial contient : `people`, `person_names`, `events`,
`event_participants`, `relationships`, `relationship_participants`, `sources`,
`assertions`, `assertion_sources`, `media`, `media_links`, `audit_log`,
`conversations`, `messages`, `proposals`, `schema_migrations`. La migration v2
ajoute `archived_at` et `archive_reason` aux six tables d'entités afin de
matérialiser la corbeille sans casser les clés étrangères.

### Transactions et concurrence

- Toutes les écritures passent par `commit(WriteBatch)`.
- Une seule connexion est protégée par un `Mutex` ; les appels sont exécutés
  sur un thread bloquant via `spawn_blocking`. C'est adapté à un usage local
  mono-utilisateur.
- SQLite est configuré en WAL, `foreign_keys = ON`, `synchronous = NORMAL`.
- Chaque entité porte une `revision` monotone. Les mises à jour fournissent
  `expected_revision` ; une valeur obsolète renvoie un conflit.
- Le stockage refuse un lot de mutations sans entrée d'audit, et refuse de
  supprimer physiquement une ligne qui n'est pas archivée : ces deux garanties
  ne dépendent pas du service appelant.
- Les propositions gardent leur `conversation_id` après suppression de la
  conversation : la piste de revue survit à l'historique de discussion, la
  colonne n'a donc volontairement pas de clé étrangère.
- La suppression ordinaire est un archivage logique audité. La purge physique
  est séparée : elle exige une entité déjà archivée, la révision exacte, la
  confirmation textuelle `PURGER` (saisie à l'acceptation lorsqu'il s'agit
  d'une proposition) et l'absence de dépendances structurelles.
  Les liens de médias pointant vers la cible purgée sont retirés dans la même
  transaction.

### Audit et provenance

Chaque lot porte une ou plusieurs entrées `AuditEntry` :

```rust
AuditEntry {
    at, actor, action,
    entity_kind, entity_id, details
}
```

Les acteurs sont des chaînes stables : `user`, `ai:<provider>`,
`<approbateur>-approved:<proposer>:<proposal_id>`, `extension:<id>`.
L'approbateur figure dans l'acteur d'audit de la mutation ; l'entrée
`proposal.accept` est écrite avec l'identité de l'approbateur. L'audit est écrit
dans la même transaction que la mutation. Il n'est pas modifiable depuis les
interfaces.

### Migrations

`MIGRATIONS` est une liste ordonnée `(version, SQL)`. Une migration déjà
appliquée ne doit jamais être éditée : on ajoute un fichier et on incrémente la
version. La table `schema_migrations` et `PRAGMA user_version` enregistrent
l'état. `genea doctor` et `StoreStats` exposent la version courante.

Les colonnes dérivées (`search_text`, `date_sort`, `primary_name`, …) sont des
copies recalculables des contenus JSON, écrites une fois à l'insertion ou à la
mise à jour. La table `meta` porte `search_index_version`, incrémentée quand les
règles de normalisation changent : une base peuplée avec des règles plus
anciennes est signalée au démarrage, et `genea reindex` reconstruit toutes ces
colonnes en une transaction, sans toucher aux révisions ni à l'audit.

## Médias

`LocalMediaStore` calcule le SHA-256 des octets, valide la clé sous forme de
hash minuscule, écrit dans un fichier temporaire puis renomme atomiquement.
L'objet final vit sous `<racine>/<deux premiers caractères>/<sha256>`. Aucun
chemin fourni par l'utilisateur n'atteint le système de fichiers.

### Sauvegarde composite

`genea backup <répertoire>` crée un répertoire neuf contenant `genea.db`
(copie cohérente obtenue par `VACUUM INTO`, valide même pendant une écriture),
les octets de tous les médias sous `media/` dans le même agencement que le
magasin, et un `manifest.json`. Sauvegarder la seule base laisserait chaque
`Media` pointer vers des octets introuvables après restauration.
`genea restore` accepte ce répertoire — les objets médias absents sont
recopiés, sans écraser ceux présents puisque les clés sont adressées par
contenu — ainsi qu'un ancien fichier `.db` seul.

Les métadonnées (`Media`) vivent dans SQLite et référencent l'objet par
`storage_key` et `content_hash`. Les liens média → personne, événement, source
ou assertion sont des lignes de `media_links`.

## Import et export GEDCOM

L'import GEDCOM 5.x est un adaptateur d'entrée de la CLI. Il analyse le fichier
hors de la base, construit un `WriteBatch` et l'écrit en une seule transaction
atomique, avec une entrée d'audit `import:gedcom` par entité. Les identifiants
sont déterministes et dérivés du contenu (`gedcom-<xref>`, puis
`gedcom-<xref>-<BALISE>-<n>`, `gedcom-r-<personne>-<personne>-<nature>` et
`gedcom-a-<sujet>-<source>`), `--dry-run` affiche l'analyse sans écrire et
`--skip-existing` ignore les enregistrements déjà présents.

L'export produit du GEDCOM 5.5.1 pour l'espace de travail actif — la
corbeille et les dépendances masquées sont exclues — et pour le même
sous-ensemble : noms, sexe, notes, événements, filiations, unions, sources et
citations. Les éléments sans
équivalent (relations de fratrie, médias, genres de noms, statuts d'assertion)
sont signalés par des avertissements. Le sous-ensemble exact et les limites
sont documentés dans le [`README`](../README.md#import-gedcom).

## Interface web

`genea-web` embarque les assets HTML/CSS/JS dans le binaire. Le serveur :

- refuse de se lier à une adresse non loopback ;
- vérifie l'en-tête `Host` et, s'il est présent, l'en-tête `Origin` ;
- ajoute CSP, `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`,
  `Referrer-Policy: no-referrer` et `Cache-Control: no-store` ;
- expose des routes de lecture et des routes d'écriture médiées par le circuit
  de propositions ; aucune route n'applique une mutation directement ;
- exige l'en-tête `X-Genea-Write` sur les routes mutantes, avec un jeton
  aléatoire par instance servi par `GET /api/write-token` et comparé en temps
  constant ;
- diffuse les changements via `/api/events` (WebSocket) à partir du `UiBus`
  applicatif ;
- relaie la conversation en server-sent events depuis `POST /api/chat`, quand
  un orchestrateur est fourni au routeur.

Routes de lecture : `/`, `/app.js`, `/app.css`, `/api/health`, `/api/stats`,
`/api/people`, `/api/people/{id}`, `/api/people/{id}/tree`, `/api/timeline`,
`/api/sources`, `/api/proposals`, `/api/search`, `/api/audit`,
`/api/media/{id}`, `/api/events`.

Routes d'écriture : `POST /api/proposals` (création d'une proposition, acteur
`web:browser`), `POST /api/proposals/{id}/accept` et
`POST /api/proposals/{id}/reject` (décision humaine, acteur `user`), et
`POST /api/chat` (tour de conversation, acteur `ai:<provider>` pour les
propositions). `POST /api/proposals` accepte la forme stricte
`ProposedMutation` et une forme de formulaire où `start_date`, `end_date`,
`date` et `place` sont des chaînes ; le serveur les convertit avec
`GenealogicalDate::parse` et `Place::new` avant d'enregistrer la proposition.

Le chat ne diffuse que du texte et un résultat final JSON ; les écritures du
modèle traversent le registre d'outils et deviennent des propositions, jamais
des mutations. Le détail du modèle de menace et du jeton est dans
[`security.md`](security.md), l'[ADR 0007](adr/0007-web-proposals-write-token.md)
et l'[ADR 0008](adr/0008-web-streaming-chat.md).

## Frontière d'extension

Le processus hôte :

1. lit et valide le manifeste (données, jamais exécutées) ;
2. exige une décision de confiance explicite ;
3. résout un point d'entrée relatif au manifeste, jamais via `PATH` ;
4. lance le processus avec un environnement réduit (sans les secrets de
   l'hôte) et `kill_on_drop(true)` ;
5. échange du JSON-RPC 2.0 délimité par des nouvelles lignes sur stdio ;
6. impose un délai d'attente par requête (10 s par défaut) ;
7. vérifie les permissions déclarées avant de transmettre des données.

Détails : [`extension-protocol.md`](extension-protocol.md).

## Dette d'architecture connue

Deux refontes structurelles identifiées par la revue de code sont
volontairement différées ; aucune n'a d'effet visible pour l'utilisateur :

- **Enveloppe d'entité factorisée** : `metadata`, `archived_at`,
  `archive_reason`, `created_at`, `updated_at`, `revision` et le corps de
  `touch()` sont dupliqués dans les six types d'entités. Une composition
  (`EntityEnvelope` + `#[serde(flatten)]` pour préserver la forme sérialisée)
  est la cible ; elle touche une quarantaine de sites de construction et
  exige une validation de compatibilité ascendante des payloads stockés.
- **Taxonomie d'entités unifiée** : `EntityKind`, `SubjectRef`, `MediaTarget`
  et les codes textuels décrivent la même taxonomie sans source commune, avec
  des couvertures différentes (`MediaTarget` accepte `Source`, `SubjectRef`
  non). La cible est un `EntityRef { kind, id }` unique dont les deux
  dérivent — y compris pour permettre une assertion « à propos d'une
  source », que le modèle actuel ne peut pas exprimer.

## Décisions consignées

- [ADR 0001](adr/0001-hexagonal-workspace.md) : workspace hexagonal pragmatique.
- [ADR 0002](adr/0002-sqlite-hybrid-schema.md) : schéma SQLite hybride.
- [ADR 0003](adr/0003-openai-compatible-provider.md) : pas de moteur GGUF
  intégré, adaptateur compatible OpenAI.
- [ADR 0004](adr/0004-human-approved-ai-writes.md) : écritures de l'IA
  uniquement sous forme de propositions.
- [ADR 0005](adr/0005-extension-trust-stdio.md) : confiance explicite et
  JSON-RPC stdio.
- [ADR 0006](adr/0006-read-only-loopback-web.md) : interface web locale
  protégée, sans mutation directe ; complété par l'ADR 0007 pour les
  propositions et décisions.
- [ADR 0007](adr/0007-web-proposals-write-token.md) : propositions et
  décisions depuis le navigateur, avec jeton d'écriture local.
- [ADR 0008](adr/0008-web-streaming-chat.md) : assistant conversationnel dans
  le web, réponse en server-sent events et écritures toujours proposées.
