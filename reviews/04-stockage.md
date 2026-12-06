# 04 — Stockage (`genea-storage-api`, `genea-storage-sqlite`, `genea-media-local`)

Périmètre lu : les deux crates de stockage au complet (contracts, conformance,
`lib.rs` 1 424 lignes, `write.rs` 829 lignes, `convert.rs`, `search.rs`, les
deux migrations SQL), `genea-media-local` et ses tests, plus
`tests/provider.rs`.

## Ce qui est solide

- **Aucune entrée utilisateur n'atteint le SQL par `format!`.** Les seules
  concaténations portent sur des constantes, des `where_clause` littérales ou
  des noms de tables `&'static str` ; toutes les valeurs passent par `params!`.
- **Concurrence optimiste réellement appliquée en SQL**, pas seulement en Rust :
  `WHERE id = ?1 AND revision = ?10` (`write.rs:132`), `ensure_next_revision`
  (`write.rs:690`), distinction conflit/introuvable (`write.rs:680-688`).
- **Intégrité référentielle vérifiée dans la transaction de suppression**, avec
  le raisonnement anti-course documenté (`write.rs:558-560`, `575-605`) et
  `pragma_foreign_key_check` dans `health_check` (`lib.rs:1030-1040`).
- Le schéma redouble des invariants du domaine (`PRIMARY KEY (event_id,
  person_id)`, `ON DELETE RESTRICT`) et les clés média ne touchent jamais le
  disque sans validation stricte (`genea-media-local/src/lib.rs:37-56`, test
  `../../etc/passwd` en `tests/media.rs:45`).
- La sauvegarde refuse d'écraser une destination existante (`lib.rs:1051-1054`).

## Constats

### ST-1 — `set_proposal_status` n'est pas un compare-and-set
- Gravité : élevé · Catégorie : sécurité · Statut : [v]
- Preuve : `crates/genea-storage-sqlite/src/lib.rs:1400-1413`
```rust
let changed = connection
    .execute(
        "UPDATE proposals SET status = ?2, decided_at = ?3 WHERE id = ?1",
        params![id, status.as_str(), convert::time_text(decided_at)],
    )
```
- Problème : aucune condition sur l'état courant, donc aucune protection contre
  une double décision concurrente. La seule barrière est le test applicatif
  (AP-2), qui est un lire-puis-écrire non transactionnel. Deux processus — cas
  explicitement supporté (`lib.rs:37-40`) — appliquent la même mutation deux
  fois.
- Correctif : `WHERE id = ?1 AND status = ?4` avec renvoi de `Conflict` si
  `changed == 0`, et `expected_status` dans le contrat `ProposalStore`.

### ST-2 — `StoreSnapshot` se dit « complet » mais omet les liens média
- Gravité : moyen · Catégorie : lisibilité · Statut : [v]
- Preuve : `crates/genea-storage-api/src/repository.rs:207-219`
```rust
/// Complete structured snapshot used by exports. Unlike normal list methods,
/// it deliberately includes archived rows and dependent rows hidden from the
/// active workspace, so exporting cannot silently discard recoverable data.
pub struct StoreSnapshot {
    pub people: Vec<Person>,
    ...
    pub media: Vec<Media>,
}
```
- Problème : les associations média→cible vivent uniquement dans `media_links`
  et ne figurent pas dans la structure, alors que la docstring l'annonce comme
  la source des exports. La conséquence n'est pas une perte de données — l'export
  compense en interrogeant `targets_for_media` média par média
  (`crates/genea-application/src/service.rs:2916-2940`) — mais cette
  compensation est invisible depuis le contrat, non testée, et coûte une requête
  par média (N+1 sur un export complet). Un futur consommateur du « snapshot
  complet » perdra les liens sans avertissement.
- Correctif : ajouter `media_links` (ou une méthode `targets_for_media(&[MediaId])`)
  au contrat, et utiliser ce lot dans l'export.
- Note de revue : ce constat avait d'abord été rapporté comme « perte de données
  à l'export » ; la vérification du chemin `collect_export` montre que les liens
  sont bien exportés. La sévérité est ramenée à **moyen** pour cette raison.

### ST-3 — `snapshot()` n'est pas encapsulé dans une transaction de lecture
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-storage-sqlite/src/lib.rs:849-860`
```rust
async fn snapshot(&self) -> Result<StoreSnapshot> {
    self.call(|connection| {
        Ok(StoreSnapshot {
            people: convert::load_all_json(
```
- Problème : six `SELECT` séquentiels sans `BEGIN DEFERRED`. En WAL et en
  multi-processus, une écriture concurrente entre deux lectures produit un
  export incohérent (relation pointant vers une personne archivée, compteurs
  différents de `stats()`). `purge_entity` construit son plan de purge sur cet
  instantané (AP-15).
- Correctif : une transaction `DEFERRED` (ou un `SAVEPOINT`) autour des lectures.

### ST-4 — Rien n'empêche une purge physique d'une entité jamais archivée
- Gravité : moyen · Catégorie : architecture · Statut : [r]
- Preuve : `crates/genea-storage-sqlite/src/write.rs:657-669` et le test
  `crates/genea-storage-sqlite/tests/provider.rs:269-273` qui supprime une
  personne avec `expected_revision: 1`, jamais archivée.
```rust
&format!("DELETE FROM {table} WHERE id = ?1 AND revision = ?2"),
```
- Problème : `docs/architecture.md` et `service.rs:619-622` affirment que la
  purge « exige une entité déjà archivée » ; cet invariant n'existe que dans le
  service, pas dans le contrat de stockage. Tout consommateur direct du dépôt
  peut détruire définitivement une entité vivante, sans corbeille ni mot de
  confirmation.
- Correctif : `AND archived_at IS NOT NULL` dans la suppression, avec
  `Conflict` explicite, et un cas de conformance.

### ST-5 — `commit()` accepte un lot sans aucune entrée d'audit, avec un acteur libre
- Gravité : moyen · Catégorie : sécurité · Statut : [r]
- Preuve : `crates/genea-storage-sqlite/src/lib.rs:195-205` et
  `crates/genea-storage-api/src/repository.rs:86`
```rust
for entry in &audit {
    transaction.execute(
        "INSERT INTO audit_log(at, actor, action, entity_kind, entity_id, details)
```
- Problème : rien n'exige `!batch.audit.is_empty()` pour une mutation, et
  `actor` est une chaîne quelconque non validée. La garantie « audit écrit dans
  la même transaction » reste une convention d'appelant : un lot écrit par le
  chemin IA peut être persisté sans trace, ou avec `actor: "user"`, donc
  indiscernable d'une action humaine (voir AP-16).
- Correctif : refuser un lot non vide sans entrée d'audit, et valider le préfixe
  d'acteur contre une liste fermée.

### ST-6 — Les filtres texte n'échappent pas les jokers `LIKE`, contrairement à la recherche
- Gravité : moyen · Catégorie : correction · Statut : [v]
- Preuve : `crates/genea-storage-sqlite/src/lib.rs:242-247` et `:325-328`,
  contre `crates/genea-storage-sqlite/src/search.rs:14,34`
```rust
let text_pattern = text.as_ref().map(|value| format!("%{value}%"));
...
WHERE n.person_id = p.id AND n.normalized LIKE ?1
) OR p.search_text LIKE ?1)
```
```rust
let pattern = format!("%{}%", escape_like(&query));
... WHERE ... search_text LIKE ?1 ESCAPE '\\'
```
- Problème : `convert::escape_like` existe mais n'est pas utilisé par
  `list_people`/`list_events`, et la clause n'a pas de `ESCAPE`. Comme
  `search_people` passe directement la saisie utilisateur
  (`service.rs:358-362`), taper `%` renvoie **toutes** les personnes, `J_hn`
  trouve `John`, et un motif du type `%a%b%c%…` force un balayage complet à
  chaque frappe. Ce n'est pas une injection (les valeurs restent des
  paramètres), c'est une incohérence de sémantique et un coût.
- Correctif : réutiliser `escape_like` + `ESCAPE '\'` dans les deux
  `where_clause`, et couvrir `%`/`_` dans la conformance.

### ST-7 — `update_media` ne réécrit pas les colonnes dérivées du payload
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-storage-sqlite/src/write.rs:548-553` contre
  l'insertion `:505-511`
```rust
"UPDATE media SET kind = ?2, file_name = ?3, search_text = ?4, payload = ?5,
                  updated_at = ?6, revision = ?7, archived_at = ?8, archive_reason = ?9
 WHERE id = ?1 AND revision = ?10",
```
- Problème : `mime_type`, `content_hash` et `byte_size` sont mutables dans le
  domaine et écrits à l'insertion, mais pas à la mise à jour. Après un
  `UpdateMedia`, `idx_media_hash` référence un hash qui n'existe plus et la
  recherche renvoie l'ancien type en `snippet`. C'est exactement la
  désynchronisation schéma/payload que tous les autres `update_*` évitent.
- Correctif : réécrire ces trois colonnes, et tester un `UpdateMedia` en
  conformance.

### ST-8 — `append_message` écrit message et conversation hors transaction
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-storage-sqlite/src/lib.rs:1213-1240`
```rust
connection
    .execute(
        "INSERT INTO messages(id, conversation_id, role, content, tool_calls,
...
    .execute(
        "UPDATE conversations SET updated_at = ?2 WHERE id = ?1",
```
- Problème : les deux `execute` sont indépendants, alors que toutes les autres
  écritures passent par `commit()` atomique. Si l'`UPDATE` échoue, le message
  est durablement inséré alors que `updated_at` reste périmé — et l'ordre de
  `list_conversations` (tri `updated_at DESC`) devient faux. L'`UPDATE` ne
  vérifie pas `changed == 0` : ajouter un message à une conversation inexistante
  ne donne qu'une erreur de clé étrangère brute.
- Correctif : `connection.transaction()`, et `NotFound` si `changed == 0`.

### ST-9 — `MediaStore::delete` détruit un objet partagé : pas de ref-count
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-media-local/src/lib.rs:73` (déduplication) et `:132`
```rust
if destination.exists() {
    debug!(key, "media object already exists (deduplicated)");
```
- Problème : deux `Media` distincts peuvent partager la même clé (déduplication
  par contenu), et `delete(key)` ne sait pas qu'un autre enregistrement la
  référence. Le seul garde-fou est un comptage applicatif sur un `snapshot`
  pris **avant** le commit (`service.rs:791-795`) : hors contrat, non testé,
  non atomique.
- Correctif : porter le comptage dans la transaction (table `media_blobs`), ou
  exposer `delete_if_unreferenced`.

### ST-10 — Aucun moyen d'énumérer les médias : sauvegarde partielle garantie
- Gravité : moyen · Catégorie : architecture · Statut : [r]
- Preuve : `crates/genea-storage-api/src/media.rs:26-32` (le trait n'expose que
  `put/get/delete/exists/health_check`) et
  `crates/genea-application/src/service.rs:233-235`
```rust
pub async fn backup(...) { Ok(self.repository.backup_to(destination).await?) }
```
- Problème : `genea backup` ne copie que la base SQLite ; les octets des médias
  ne sont ni copiés ni énumérables via le contrat. Après restauration, chaque
  `Media` pointe vers une clé absente, sans détection possible. Corollaire : les
  blobs écrits avant une proposition rejetée (WE-5) sont orphelins à vie, faute
  de GC.
- Correctif : `list_prefix`/`export_to` dans le contrat, sauvegarde composite
  base + médias, GC des clés non référencées.

### ST-11 — `put` renomme sans `fsync`
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-media-local/src/lib.rs:95-99`
```rust
if let Err(error) = tokio::fs::write(&temporary, &media.bytes).await {
...
match tokio::fs::rename(&temporary, &destination).await {
```
- Problème : ni le fichier temporaire ni le répertoire ne sont synchronisés
  avant/après le `rename`. Une coupure peut laisser un objet vide ou absent
  alors que la métadonnée `Media` est validée (`synchronous = NORMAL`). La
  déduplication se fiant ensuite au seul `exists()` (`:73`), tous les `put`
  ultérieurs du même contenu renverront un succès sur un objet corrompu.
- Correctif : `sync_all()` sur le temporaire, puis synchronisation du
  répertoire parent après le renommage.

### ST-12 — `put` valide le MIME plus faiblement que le domaine : blob écrit puis proposition refusée
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-media-local/src/lib.rs:65-66` contre
  `crates/genea-domain/src/media.rs:154-163`
```rust
if media.mime_type.trim().is_empty() || !media.mime_type.contains('/') {
    return Err(StorageError::invalid("invalid media MIME type"));
}
```
- Problème : un type contenant `\r\n` ou long de 300 octets est accepté, les
  octets sont écrits, puis `Media::new` les rejette au moment de la proposition :
  blob orphelin et point de défaillance illisible. Le champ `file_name` de
  `PutMedia` n'est d'ailleurs jamais utilisé par l'implémentation.
- Correctif : factoriser la validation MIME du domaine, ou retirer `file_name`.

### ST-13 — Les colonnes de recherche n'ont aucun chemin de reconstruction
- Gravité : moyen · Catégorie : architecture · Statut : [r]
- Preuve : `crates/genea-storage-sqlite/src/write.rs:95`
```rust
let search_text = normalize(&person_search_text(person));
```
- Problème : `search_text`, `normalized`, `date_sort`, `place_text` sont
  calculés une seule fois à l'écriture ; aucune migration, commande ni `UPDATE`
  de reconstruction n'existe (`reindex`/`rebuild` : aucun résultat). Toute
  correction de `normalize` (`convert.rs:38-59`) rend silencieusement
  non recherchables toutes les lignes antérieures.
- Correctif : une version d'index dédiée et une commande `reindex()`.

### ST-14 — `proposals.conversation_id` n'a pas de clé étrangère
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-storage-sqlite/migrations/0001_init.sql:185` contre
  `:175-176` (`messages` en a une, en cascade)
- Problème : `delete_conversation` laisse des propositions pointant vers une
  conversation supprimée. Le choix est peut-être volontaire (conserver la piste
  de revue), mais il n'est ni documenté ni testé.
- Correctif : `ON DELETE SET NULL` + documentation, ou documenter et tester.

### ST-15 — Le passage en WAL n'est pas vérifié et aucun checkpoint n'est géré
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-storage-sqlite/src/lib.rs:146-149`
```rust
if wal {
    let _: String = connection
        .query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))
```
- Problème : le mode retourné est jeté. Si SQLite refuse le WAL (partage réseau,
  base en lecture seule), l'ouverture réussit en mode `delete` alors que la
  documentation promet le WAL. Aucun `journal_size_limit` ni
  `wal_checkpoint(TRUNCATE)` : le `-wal` peut croître, et une copie du seul
  `.db` perd les écritures récentes.
- Correctif : vérifier la valeur retournée, fixer `journal_size_limit` et
  checkpoint avant `backup_to`.

### ST-16 — Un panic empoisonne le mutex et rend le stockage définitivement inutilisable
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-storage-sqlite/src/lib.rs:84-86`
```rust
let mut guard = connection
    .lock()
    .map_err(|_| StorageError::backend("SQLite connection mutex poisoned"))?;
```
- Problème : aucun code ne relâche l'empoisonnement. Un unique panic dans un
  `spawn_blocking` transforme toutes les opérations suivantes en erreur
  `Backend`, y compris `health_check`, sans réouverture possible.
- Correctif : `PoisonError::into_inner` après contrôle d'intégrité, ou documenter
  que le store doit être reconstruit et l'exposer dans `health_check`.

### ST-17 — Conversions saturantes silencieuses sur des champs exposés
- Gravité : faible · Catégorie : correction · Statut : [v]
- Preuve : `crates/genea-storage-sqlite/src/convert.rs:16`,
  `crates/genea-storage-sqlite/src/lib.rs:841`,
  `crates/genea-storage-sqlite/src/write.rs:166,525`
```rust
Ok(u64::try_from(value).unwrap_or(0))
```
```rust
revision: u32::try_from(revision).unwrap_or(u32::MAX),
```
- Problème : une révision hors `u32` (base éditée à la main, import tiers)
  s'affiche `4294967295` et devient inutilisable pour une purge (le
  `WHERE revision = ?` ne matche plus). La saturation masque une corruption au
  lieu de la signaler.
- Correctif : `StorageError::InvalidData` sur conversion impossible.

### ST-18 — `EventFilter::kind` est une `String` libre : filtre silencieusement vide
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-storage-api/src/repository.rs:165-169`
```rust
pub struct EventFilter {
    pub person_id: Option<PersonId>,
    pub kind: Option<String>,
```
- Problème : la comparaison SQL porte sur `kind.code()` ; un appelant qui passe
  `"Birth"` ou `"naissance"` obtient `total = 0` sans erreur, impossible à
  distinguer de « aucun événement ». Tous les autres filtres sont typés.
- Correctif : `Option<EventKind>` normalisé via `from_code`.

### ST-19 — `stats()` échoue sur une base non migrée, contrairement au contrat
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-storage-sqlite/src/lib.rs:1014-1016` contre
  `schema_version()` (`:162-166`)
```rust
stats.schema_version = connection.query_row(
    "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
```
- Problème : le contrat dit « 0 quand le store n'est pas initialisé »
  (`repository.rs:231`), mais `stats()` interroge la table sans test
  d'existence : sur une base neuve, `genea doctor` affiche une erreur technique
  au lieu d'un schéma non initialisé.
- Correctif : réutiliser la détection de `schema_version()`.

### ST-20 — `PageRequest` expose ses champs et `has_more()` est mort et faux
- Gravité : faible · Catégorie : lisibilité · Statut : [r]
- Preuve : `crates/genea-storage-api/src/page.rs:5-8,12-15,67-70`
```rust
pub limit: u32,
pub offset: u32,
...
limit: limit.clamp(1, 500),
```
- Problème : un littéral de structure contourne le clamp — c'est déjà le cas
  avec `DEFAULT_PAGE` (`service.rs:39-42`) — donc `PageRequest { limit: 0 }`
  produit `LIMIT 0` avec un `total` non nul. `has_more()` n'est appelée nulle
  part et sa condition renvoie `false` pour une page vide en offset 0 comme
  `true` pour une page vide en offset > 0.
- Correctif : champs privés + constructeurs, et simplifier ou supprimer
  `has_more()`.

### ST-21 — `is_empty()` ignore l'audit ; `LinkMedia`/`UnlinkMedia` réussissent dans le vide
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-storage-api/src/repository.rs:140-143` et
  `crates/genea-storage-sqlite/src/write.rs:71-86`
```rust
pub fn is_empty(&self) -> bool {
    self.operations.is_empty()
```
- Problème : un lot ne contenant que des entrées d'audit est déclaré vide :
  l'optimisation `if batch.is_empty() { return }` perdrait la piste d'audit.
  `UnlinkMedia` sur un lien inexistant (et `LinkMedia` déjà présent, via
  `INSERT OR IGNORE`) renvoie un succès qui laisse croire à une modification.
- Correctif : `operations.is_empty() && audit.is_empty()`, et `NotFound` sur
  `UnlinkMedia` sans effet.

### ST-22 — `backup_to` convertit le chemin avec perte
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-storage-sqlite/src/lib.rs:1055-1058`
```rust
let path = destination.to_string_lossy().to_string();
connection.execute("VACUUM INTO ?1", params![path])
```
- Problème : sur un chemin non-UTF-8, `VACUUM INTO` écrit dans un **autre**
  fichier que celui testé par `exists()`, et le log affiche un chemin différent.
- Correctif : refuser explicitement les chemins non-UTF-8, ou passer le chemin
  par un type binaire.

### ST-23 — `migrate()` n'est pas atomique et entretient deux sources de version
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-storage-sqlite/src/lib.rs:96-108`
```rust
.execute_batch(
    "CREATE TABLE IF NOT EXISTS schema_migrations (
...
let mut current: u32 = connection.query_row(
    "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
```
- Problème : création de table et lecture de version hors transaction ; deux
  processus qui migrent lisent tous deux `0`, le second rejoue `0001` puis
  échoue sur l'`INSERT` en doublon avec un `constraint violation` incompréhensible.
  `PRAGMA user_version` est écrit mais jamais relu, et `MAX(version)` ignore un
  trou dans la séquence.
- Correctif : une transaction `IMMEDIATE` unique, et vérifier l'ensemble des
  versions appliquées.

### ST-24 — `normalize` tronque les minuscules multi-caractères
- Gravité : faible · Catégorie : correction · Statut : [v]
- Preuve : `crates/genea-storage-sqlite/src/convert.rs:55-59`
```rust
other => vec![other.to_lowercase().next().unwrap_or(other)],
```
- Problème : `char::to_lowercase` peut produire plusieurs caractères ; seul le
  premier est conservé (`İ` perd son point combinant), et `ẞ` n'est pas traité
  symétriquement à `ß → "ss"`. Comme la normalisation alimente à la fois
  l'index et la requête, certaines graphies deviennent introuvables — sans que
  ce soit documenté.
- Correctif : `flat_map` sur tous les caractères produits, avec test sur `İ`/`ẞ`.

## Couverture de tests du stockage

La conformance (`crates/genea-storage-api/src/conformance.rs`, 690 lignes) est
un bon outil, mais elle est incomplète sur des points qui correspondent
exactement aux constats ci-dessus :

- **Aucune mise à jour autre que `UpdatePerson`** : `UpdateEvent`,
  `UpdateRelationship`, `UpdateSource`, `UpdateAssertion`, `UpdateMedia`,
  `UnlinkMedia` et tous les `Delete*` sauf `DeletePerson` ne sont jamais testés
  — d'où ST-7 et ST-21.
- **Jokers LIKE** : la conformance n'utilise que `"martin"` et `"durand"`,
  jamais `%` ni `_` (ST-6).
- **Cascade de `delete_conversation`** : la disparition des messages n'est pas
  vérifiée (ST-14).
- **Machine à états des propositions** : seul `Pending → Accepted` est testé,
  jamais une transition depuis un état décidé, ni la concurrence (ST-1).
- **Sauvegarde** : testée sur une base **vide** ; ni données réelles, ni
  destination existante, ni WAL non checkpointé (ST-15, ST-22).
- **Instantané** : seuls `snapshot.people` sont contrôlés (ST-2, ST-3).
- **Médias partagés** : l'égalité de clé est vérifiée, jamais la survie de
  l'autre référence après `delete` (ST-9).
- **Contraintes bloquantes** : `ensure_no_assertion_subject` /
  `ensure_no_media_target` et le `RESTRICT` de `assertion_sources` ne sont pas
  couverts.
- **Base non migrée** : `stats()` et `health_check()` sur une base vierge ne
  sont jamais vérifiés (ST-19).
