# Revue de code — genea

Revue détaillée du dépôt `genea` au commit `bb88d02` (« Launch Genea in the
terminal with on-demand browser views »), arbre de travail propre.

## Périmètre

| Mesure | Valeur |
| --- | --- |
| Crates du workspace | 13 + `tests/e2e` + `extensions/examples/lifespan` |
| Rust de production et de test | ~28 000 lignes |
| Front web embarqué | 3 488 lignes (`index.html`, `app.js`, `app.css`) |
| Tests | 168 tests, 28 suites |
| Documentation | `README`, `docs/architecture.md`, `docs/domain-model.md`, `docs/security.md`, 8 ADR |

Tout a été couvert : domaine, application, stockage SQLite, magasin média,
IA et orchestrateur, interface web (serveur et client), CLI, TUI, hôte
d'extensions, imports/exports GEDCOM et JSON, CI, Docker et scripts.

## Méthode

1. Lecture du socle documentaire (architecture, modèle de domaine, ADR 0001 à
   0008, `docs/security.md`, `CHANGELOG`).
2. Sept relectures intégrales en parallèle, une par zone du dépôt, fichier par
   fichier, avec obligation de citer `chemin:ligne` et le code exact.
3. Relecture personnelle et vérification dans les sources des constats les
   plus lourds (voir la colonne « statut » ci-dessous) : aucun constat critique
   n'est retenu sans avoir été relu dans le code.
4. Exécution réelle de la suite pour établir l'état factuel :
   `cargo test --workspace --all-targets` → **168 tests, 0 échec**, puis
   `cargo clippy --workspace --all-targets` → **aucun avertissement**.

### Légende

- **[v]** : constat vérifié par moi dans le code cité.
- **[r]** : constat rapporté après lecture intégrale du fichier par le
  relecteur de la zone, non re-vérifié ligne à ligne par moi.
- Gravités : **critique** (perte ou corruption de données, contournement d'une
  garantie annoncée), **élevé** (défaillance atteignable en usage normal),
  **moyen** (défaut réel à impact limité ou conditionnel), **faible**
  (robustesse, cohérence, lisibilité).

## Verdict d'ensemble

Le socle est nettement au-dessus de la moyenne d'un MVP. Ce qui tient :

- la découpe hexagonale est réelle, pas décorative : le domaine ne dépend que
  de `chrono`/`serde`/`uuid`, et aucune couche basse ne connaît Axum, Ratatui
  ou un fournisseur concret ;
- `unsafe` est interdit au niveau du workspace et aucun crate ne le réactive ;
- aucune injection SQL : toutes les valeurs passent par `params!`, les seules
  concaténations portent sur des constantes ou des noms de tables `&'static` ;
- le garde `Host`/`Origin`, le jeton d'écriture comparé en temps constant, la
  CSP et le refus de lier une adresse non loopback sont correctement ordonnés
  (garde local avant jeton, refus avant `TcpListener::bind`) ;
- 168 tests verts, Clippy `pedantic` silencieux, `cargo-deny` et `cargo-audit`
  câblés dans la CI, dépendances verrouillées, aucun secret dans le dépôt.

Ce qui ne tient pas encore, et qui justifie les sévérités hautes :

| # | Constat | Zone |
| --- | --- | --- |
| AP-1 / ST-1 | L'acceptation d'une proposition applique la mutation **avant** de changer son statut, sans compare-and-set : une erreur de statut ou deux approbations concurrentes créent la donnée deux fois | application, stockage |
| AP-4 | `PurgeEntity` figure dans `ProposedMutation` : le mot `PURGER` voyage dans le payload, donc une suppression physique irréversible tient à un seul clic « Accepter » | application |
| WE-1 | La forme dite « relâchée » des mises à jour web efface en silence `place`, `description`, `participants`, `notes` d'un événement ou d'une relation existants | web |
| WE-2 / AP-6 | Le `mime_type` d'un média n'est jamais confronté aux octets : du HTML peut être servi `inline` sur l'origine de l'application, après simple approbation | web, application |
| AI-4 | `reqwest` suit les redirections : `allow_remote_data = false` est contournable par un `307` vers un hôte distant | IA |
| AI-1 | Un `StreamEvent::Error` suivi de `Completed` est ignoré : l'échec du modèle devient « Aucune réponse générée. » | IA |
| AI-2 / AI-3 | L'historique persiste les `tool_calls` avant leurs résultats, et la fenêtre de 40 messages coupe au milieu d'un échange : la conversation devient définitivement invalide côté fournisseur | IA |
| EN-2 / EN-3 | Une extension hérite de tout l'environnement (donc de la clé d'API) et un manifeste peut faire exécuter n'importe quel binaire trouvé dans `PATH` | extensions |
| IE-1 / IE-2 | L'export GEDCOM n'échappe que `@` (un saut de ligne forge un enregistrement) et l'import ne déséchappe jamais `@@` (corruption croissante à chaque aller-retour) | import/export |
| IE-3 | Les identifiants `gedcom-e<n>` sont numérotés dans l'ordre d'extraction : `--skip-existing` saute silencieusement des données modifiées | import/export |
| EN-1 | `genea launch` et les autres sous-commandes ne lisent pas le même `genea.toml` par défaut | CLI |
| EN-4 | Le terminal n'est pas restauré sur panique : le shell de l'utilisateur reste en mode raw | TUI |

## Sommaire

| Document | Contenu |
| --- | --- |
| [01-architecture.md](01-architecture.md) | Découpage, dépendances, duplication transversale, cohérence documentaire |
| [02-domaine.md](02-domaine.md) | Invariants, dates, identifiants, vocabulaire, sérialisation |
| [03-application.md](03-application.md) | Circuit de propositions, atomicité, audit, arbre, chronologie, démo |
| [04-stockage.md](04-stockage.md) | SQL, transactions, schéma hybride, migrations, magasin média |
| [05-ia-orchestrateur.md](05-ia-orchestrateur.md) | Boucle d'outils, streaming, historique, adaptateur OpenAI |
| [06-interface-web.md](06-interface-web.md) | Serveur Axum, gardes, routes, SSE/WebSocket, client JS |
| [07-cli-tui-extensions.md](07-cli-tui-extensions.md) | Configuration, lanceur, terminal, hôte d'extension, CI, Docker |
| [08-import-export.md](08-import-export.md) | Parseur et exporteur GEDCOM, import JSON portable |
| [09-securite.md](09-securite.md) | Synthèse sécurité : modèle de menace confronté au code |
| [10-plan-action.md](10-plan-action.md) | Lots de correction priorisés, avec ce qui manque en tests |

## Points d'attention hors code

- `.env` (non suivi par Git, correctement ignoré) contient une clé d'API au
  format d'une clé Mistral en clair, et `genea.toml` (également ignoré) pointe
  `allow_remote_data = true` vers un hôte du réseau local. Rien n'est publié
  dans le dépôt, mais la clé a été affichée dans le terminal pendant cette
  revue : la faire tourner si ce journal de session peut être partagé.
- `data/genea.db`, `data/media`, `dist/` et `export-BloodTree.ged` sont bien
  absents du suivi Git (121 fichiers suivis au total) : aucun risque de fuite
  de données généalogiques réelles par le dépôt.

## Ce que cette revue ne couvre pas

- Aucun test de charge, de performance réelle ou de comportement sous disque
  plein (les constats de complexité sont analytiques : O(P×F), N+1, etc.).
- Aucune revue du modèle de langage lui-même : seul l'adaptateur, la boucle et
  les garde-fous sont évalués.
- Aucun test manuel de l'interface dans un navigateur : le client a été lu, pas
  exercé.
- Aucune évaluation de l'ergonomie ni du contenu généalogique des données de
  démonstration.
