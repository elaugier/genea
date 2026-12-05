# 01 — Architecture et cohérence d'ensemble

## Ce qui est solide

- **La découpe hexagonale est effective.** `genea-domain` ne dépend que de
  `chrono`, `serde` et `uuid` ; `genea-application` ignore Axum, Ratatui et le
  fournisseur concret ; `genea-storage-api` et `genea-ai-api` ne connaissent
  aucune implémentation. Les trois adaptateurs d'entrée (CLI, TUI, web)
  construisent les mêmes objets et appellent les mêmes services
  (`crates/genea-cli/src/launch.rs:26-34`).
- **Les garde-fous de compilation sont réels** : `unsafe_code = "forbid"` au
  niveau du workspace (`Cargo.toml:55`), Clippy `all` + `pedantic` en `warn`,
  `cargo fmt --check`, `cargo audit`, `cargo deny check` en CI
  (`.github/workflows/ci.yml:52-86`). Vérifié à l'exécution : Clippy ne
  produit aucun avertissement sur l'ensemble du workspace.
- **Aucun `unwrap()` en production.** Seuls des `unwrap_or`/`unwrap_or_else`
  bornants subsistent (`crates/genea-storage-sqlite/src/convert.rs:16,57`,
  `crates/genea-orchestrator/src/tools.rs:665`) — voir ST-17, DO-16 pour la
  sémantique de ces saturations.
- **La documentation d'architecture correspond au code**, à quatre exceptions
  près, listées en AR-5.

## Constats

### AR-1 — L'enveloppe d'entité est recopiée six fois
- Gravité : moyen · Catégorie : architecture · Statut : [r]
- Preuve : `crates/genea-domain/src/person.rs:144-161`, puis `event.rs:248-267`,
  `relationship.rs:296-315`, `source.rs:94-115`, `media.rs:104-127`,
  `assertion.rs:123-145`
```rust
pub struct Person {
    pub id: PersonId,
    ...
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Monotonic revision used for optimistic concurrency checks.
    pub revision: u32,
}
```
- Problème : `metadata`, `archived_at`, `archive_reason`, `created_at`,
  `updated_at`, `revision` et le corps de `touch()` sont dupliqués à
  l'identique six fois. Tout champ d'audit ajouté (par exemple `archived_by`)
  doit être répété six fois avec six `#[serde(default)]` : c'est exactement le
  point où une divergence de compatibilité ascendante s'introduit. Les dérivations
  ne sont déjà plus homogènes (`Event` et `Media` dérivent `PartialEq` sans
  `Eq` à cause de `f64`, les quatre autres dérivent `Eq`).
- Correctif : une structure `EntityEnvelope` embarquée par composition, avec une
  seule implémentation de `touch()`.

### AR-2 — Le vocabulaire des types d'entités est réécrit quatre fois
- Gravité : faible · Catégorie : architecture · Statut : [r]
- Preuve : `crates/genea-domain/src/assertion.rs:11` et
  `crates/genea-domain/src/media.rs:64-69` contre `ids.rs:105-115`
```rust
pub enum SubjectRef {
    Person(PersonId),
    Event(EventId),
    Relationship(RelationshipId),
    Media(MediaId),
```
- Problème : `EntityKind`, `SubjectRef`, `MediaTarget` et les codes textuels
  décrivent la même taxonomie sans dérivation commune, et ne couvrent pas les
  mêmes variantes : `MediaTarget` accepte `Source` et `Assertion` là où
  `SubjectRef` accepte `Media` et refuse `Source`. On ne peut donc pas formuler
  l'assertion « à propos d'une source », usage généalogique courant, et toute
  extension devra être répétée dans quatre `match` que le compilateur ne
  relie pas.
- Correctif : une source de vérité unique (`EntityRef { kind, id }`) dont
  `SubjectRef` et `MediaTarget` dérivent.

### AR-3 — Le service expose ses ports, ce qui rend ses garde-fous optionnels
- Gravité : moyen · Catégorie : architecture · Statut : [r]
- Preuve : `crates/genea-application/src/service.rs:209-217`, consommé par
  `crates/genea-web/src/lib.rs:535-538`
```rust
pub fn repository(&self) -> &Arc<dyn GenealogyRepository> {
    &self.repository
}
```
- Problème : l'hexagone ouvre ses ports, donc le filtre d'archivage, l'audit et
  la publication d'`UiEvent` deviennent facultatifs. Le handler web sert ainsi
  les octets d'un média **archivé** via `repository().get_media`, alors
  qu'`Application::media_bytes` existe ; même contournement pour
  `list_sources` et `schema_version`. Rien dans le type ne dit quel chemin est
  légitime.
- Correctif : rentrer ces accesseurs (`pub(crate)` ou `#[doc(hidden)]` réservé
  aux tests) et compléter le service pour les lectures manquantes.

### AR-4 — `UiEvent::DataChanged` transporte des identifiants qui ne sont pas des entités
- Gravité : faible · Catégorie : architecture · Statut : [r]
- Preuve : `crates/genea-application/src/service.rs:1334-1337`
```rust
self.ui.publish(UiEvent::DataChanged {
    kind,
    id: "gedcom-import".to_owned(),
});
```
- Problème : le contrat dit « l'entité `kind`/`id` a changé »
  (`crates/genea-application/src/ui.rs:20-23`). Un consommateur qui recharge
  l'entité annoncée demande la personne `gedcom-import` et affiche
  « introuvable » après chaque import. Le type du message devient polymorphe
  sans que le type Rust ne l'exprime.
- Correctif : une variante dédiée (`BulkChanged` / `ImportCompleted`).

### AR-5 — Quatre affirmations documentaires contredites par le code
- Gravité : moyen · Catégorie : lisibilité · Statut : [v]
- Preuve et écarts :
  1. `docs/adr/0007-web-proposals-write-token.md:25` : « aucune route
     n'applique une mutation directement ». Or
     `crates/genea-web/src/workspace.rs:104-107` applique un import GEDCOM
     direct (`app.import_gedcom(parsed, false)`) et `:128-131` un import de
     sauvegarde, hors circuit de propositions (voir WE-3).
  2. `docs/security.md:86` : « Toutes les réponses reçoivent » CSP, `nosniff`,
     `X-Frame-Options`, `no-store`. Or ces en-têtes sont insérés **après**
     `next.run()` (`crates/genea-web/src/lib.rs:263-281`) : les 403 du garde
     local en sont dépourvus (voir WE-12).
  3. `docs/security.md:309-310` : « Les médias ne sont pas téléversés depuis
     l'interface web dans le MVP », contredit par `crates/genea-web/src/lib.rs:126-129`
     et `docs/security.md:354-356` (voir WE-20).
  4. `docs/security.md:333` : « L'adaptateur OpenAI n'appelle que l'URL
     configurée ». Or `reqwest` suit les redirections par défaut, et aucune
     politique n'est fixée (`crates/genea-ai-openai/src/lib.rs:95-98`, voir
     AI-4).
- Problème : ces quatre phrases sont précisément celles qu'un relecteur
  externe (ou un auditeur) utiliserait comme preuve de conformité. Une
  documentation de sécurité qui promet plus que le code ne fait est un risque
  en soi.
- Correctif : corriger la documentation dans le même lot que le code
  correspondant, et ajouter ces quatre invariants aux tests (en-têtes sur
  réponse 403, absence de redirection, etc.).

### AR-6 — Le budget de contexte est déclaré mais jamais appliqué
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-ai-api/src/lib.rs:36-37` et `:264` (`estimate_tokens`,
  aucun appel dans tout `crates/`) ; côté outils
  `crates/genea-orchestrator/src/tools.rs:732,752`
```rust
let limit = optional_u32(arguments, "limit", 100)?.clamp(1, 1000);
```
- Problème : le seul bornage est un nombre de messages (40), jamais un nombre
  de tokens. Un `timeline.render` à 1 000 entrées ou six tours d'outils
  cumulés dépassent `max_context_tokens` (4 096 par défaut) et produisent un
  400 « context length exceeded » que l'utilisateur reçoit comme une erreur de
  modèle (voir AI-5).
- Correctif : estimer et tronquer avant l'appel, ou fenêtrer l'historique par
  tokens.

### AR-7 — `genea-extensions` tire l'orchestrateur, le client HTTP et `chrono` sans les utiliser
- Gravité : faible · Catégorie : architecture · Statut : [r]
- Preuve : `crates/genea-extensions/Cargo.toml:11-16`
```toml
async-trait.workspace = true
chrono.workspace = true
genea-ai-api = { path = "../genea-ai-api" }
genea-application = { path = "../genea-application" }
genea-domain = { path = "../genea-domain" }
genea-orchestrator = { path = "../genea-orchestrator" }
```
- Problème : le crate qui exécute du code tiers — le composant le plus sensible
  du dépôt — embarque inutilement l'orchestrateur, le client HTTP et `chrono`.
  Cela élargit sa surface de dépendances et contredit la pureté hexagonale
  revendiquée.
- Correctif : ne garder que `serde`/`serde_json`/`tokio`/`toml`/`thiserror` et
  déplacer `call_person_tool` hors du crate protocolaire.

### AR-8 — La MSRV annoncée n'est jamais compilée, macOS n'est jamais testé
- Gravité : faible · Catégorie : tests · Statut : [r]
- Preuve : `Cargo.toml:24` (`rust-version = "1.88"`) contre
  `.github/workflows/ci.yml:23-26,46` (`ubuntu-latest`, `windows-latest`,
  toolchain `1.96.0`) ; `release.yml:74-83` publie deux cibles macOS.
- Problème : une API stabilisée après 1.88 passe la CI et casse les
  utilisateurs de la version minimale annoncée ; et les binaires distribués
  pour macOS ne sont jamais testés sur macOS.
- Correctif : une entrée de matrice `1.88.0` limitée à `cargo check --locked`,
  et `macos-latest` dans la matrice de tests.

## Duplication transversale (à traiter avec AR-1)

| Motif | Occurrences |
| --- | --- |
| Enveloppe d'entité + `touch()` | 6 (`person`, `event`, `relationship`, `source`, `media`, `assertion`) |
| Message de conflit de révision | 11 (dont une réimplémentation manuelle en `service.rs:276-281`, voir AP-23) |
| `from_code`/`code` avec `trim_start_matches("other:")` | 10 (voir DO-8) |
| Règle `skip_existing` de l'import | 17 incréments répartis sur 3 boucles (voir AP-20) |
| `eventLabel` / `relationshipLabel` côté client | 2 copies identiques (voir WE-15) |
