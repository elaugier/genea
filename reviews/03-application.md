# 03 — Application (`genea-application`)

Périmètre lu : `lib.rs`, `service.rs` (3 121 lignes), `commands.rs`, `types.rs`,
`ui.rs`, `actor.rs`, `clock.rs`, `error.rs`, `demo.rs` et
`tests/application.rs` (1 193 lignes). Les imports/exports GEDCOM et JSON sont
traités en [08-import-export.md](08-import-export.md).

## Ce qui est solide

- **Protocole d'écriture homogène et atomique** : un `WriteBatch` par commande,
  contenant l'opération et son `AuditEntry` (`service.rs:248-262`), avec
  `expected_revision` transmis au dépôt — le conflit est donc détecté dans la
  transaction, pas seulement dans le service.
- **Purge verrouillée** : mot de confirmation obligatoire
  (`service.rs:626-630`), refus si l'entité n'est pas archivée (`751-756`),
  refus tant que des dépendances existent (`757-763`), suppression du blob
  seulement après commit et seulement s'il n'est plus partagé (`791-796`),
  avec test dédié (`tests/application.rs:1054-1101`).
- **Import JSON prudent** : références croisées validées avant toute écriture
  (`service.rs:1731-1800`), octets média vérifiés par hash et taille
  (`1546-1560`), clés média nettoyées si le commit échoue (`1663-1666`).
- Aucun `unwrap`/`expect` dans `service.rs`.

## Constats

### AP-1 — La mutation est appliquée **avant** le changement de statut de la proposition
- Gravité : critique · Catégorie : correction · Statut : [v]
- Preuve : `crates/genea-application/src/service.rs:2526-2534`
```rust
let mutation = Self::parse_proposal_mutation(&proposal)?;
let approval_actor = Actor::approval(&proposal.actor, &proposal.id);
let result = self.apply_mutation(mutation, &approval_actor).await;
let now = self.clock.now();
match result {
    Ok(()) => {
        self.proposals
            .set_proposal_status(id, ProposalStatus::Accepted, now)
            .await?;
```
- Problème : la donnée est créée, puis la proposition quitte `Pending` — dans
  deux écritures distinctes, et `apply_mutation` fait elle-même deux commits
  (`create_person` puis `record_audit`). Si `set_proposal_status` échoue
  (verrou SQLite, disque plein, arrêt du processus entre les deux appels), la
  donnée existe et la proposition reste `Pending` : la relancer recrée la
  personne. Le seul test existant (`tests/application.rs:152-159`) ne couvre
  qu'un rejeu **séquentiel**, où le statut a bien été écrit.
- Correctif : une transition `Pending → Applying` par compare-and-set **avant**
  la mutation, puis `Accepted`/`Failed`, ou une écriture unique au niveau du
  stockage (proposition + mutation + audit dans le même lot).

### AP-2 — Double acceptation concurrente : lecture `Pending` sans compare-and-set
- Gravité : élevé · Catégorie : correction · Statut : [v]
- Preuve : `crates/genea-application/src/service.rs:2522-2528` et
  `crates/genea-storage-sqlite/src/lib.rs:1403-1408`
```rust
if proposal.status != ProposalStatus::Pending {
    return Err(ApplicationError::ProposalNotPending(id.to_owned()));
}
```
```rust
"UPDATE proposals SET status = ?2, decided_at = ?3 WHERE id = ?1",
```
- Problème : statut lu puis testé en mémoire, sans condition dans l'`UPDATE`.
  Deux approbations simultanées (double-clic, deux onglets, TUI + web) lisent
  toutes deux `Pending`, appliquent toutes deux la mutation, puis écrivent
  `Accepted`. Le nouvel identifiant étant généré à l'application
  (`service.rs:181`), on obtient deux personnes pour une proposition. Le
  commentaire de `crates/genea-storage-sqlite/src/lib.rs:37-40` revendique
  explicitement l'ouverture multi-processus.
- Correctif : `set_proposal_status(id, expected_status, new_status, at)` avec
  `WHERE id = ?1 AND status = ?2`, et `Conflict` si zéro ligne modifiée. C'est
  le même correctif racine que ST-1, côté contrat.

### AP-3 — Toute erreur fige la proposition en `Failed`, définitivement
- Gravité : élevé · Catégorie : correction · Statut : [v]
- Preuve : `crates/genea-application/src/service.rs:2550-2556`
```rust
Err(error) => {
    self.proposals
        .set_proposal_status(id, ProposalStatus::Failed, now)
        .await?;
```
- Problème : une erreur transitoire (base verrouillée, `StorageError::Backend`)
  ou un conflit de révision non résoluble marque `Failed`, et `accept_proposal`
  refuse ensuite tout statut différent de `Pending` (`:2523`) : la proposition
  n'est plus jamais applicable, même après correction de la cause. Le `?` sur
  `set_proposal_status` peut de surcroît remplacer l'erreur d'origine par
  l'erreur de statut.
- Correctif : distinguer erreurs définitives et transitoires ; ne marquer
  `Failed` que pour les premières et ne jamais écraser l'erreur d'origine.

### AP-4 — `PurgeEntity` peut être proposée : `PURGER` voyage dans le payload
- Gravité : élevé · Catégorie : sécurité · Statut : [v]
- Preuve : `crates/genea-application/src/commands.rs:236-244,266` et
  `crates/genea-application/src/service.rs:2641-2643`
```rust
/// Irreversible physical deletion of an already archived entity. The exact
/// confirmation word is part of the command so a proposal cannot become a
/// purge merely by being edited or accepted accidentally.
pub struct PurgeEntity {
    ...
    pub confirmation: String,
```
```rust
ProposedMutation::PurgeEntity(command) => {
    self.purge_entity(command, actor).await?;
}
```
- Problème : la garantie est énoncée à l'envers. `confirmation` étant un champ
  du payload, un modèle ou une extension peut proposer
  `confirmation: "PURGER"`, et l'humain n'a qu'un bouton « Accepter » à
  cliquer : le mot de confirmation n'est jamais saisi par la personne qui
  déclenche la suppression physique. Toute la protection décrite dans
  `docs/architecture.md` (section « purge physique ») repose sur cette
  saisie-là.
- Correctif : refuser `PurgeEntity` dans `apply_mutation` et exiger la
  confirmation d'un appelant humain (`accept_proposal` + commande de purge
  saisie hors canal IA), ou faire de `confirmation` un paramètre d'acceptation
  et non du payload.

### AP-5 — `propose()` ne valide pas la mutation et l'audite dans un second commit
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/service.rs:2437-2444`
```rust
payload: serde_json::json!({"mutation": mutation}),
...
self.proposals.save_proposal(&proposal).await?;
self.record_audit(
```
- Problème : une proposition structurellement invalide (`CreatePerson` avec
  `names: []`, `CreateSource` avec une URL `javascript:`) est persistée et
  affichée comme actionnable, puis échoue à l'acceptation et devient `Failed`
  par AP-3 — après que l'utilisateur a lu « proposition créée ». Par ailleurs
  `save_proposal` et `record_audit` sont deux transactions : si la seconde
  échoue, la proposition existe sans trace `proposal.create`, alors
  qu'`accept_proposal` s'appuie sur cette trace
  (`conversation_person_proposal`, `:2505`).
- Correctif : valider la mutation avant stockage (constructeurs du domaine sur
  une copie) et écrire proposition + audit dans le même lot.

### AP-6 — Le `mime_type` d'un média proposé n'est jamais confronté aux octets
- Gravité : élevé · Catégorie : sécurité · Statut : [v]
- Preuve : `crates/genea-application/src/service.rs:2269-2292`
```rust
/// Records metadata for bytes already staged in the media store. The hash
/// is verified again at acceptance time so a forged proposal cannot attach
/// unrelated bytes under a misleading name or type.
...
if actual_hash != command.content_hash || actual_size != command.byte_size {
```
- Problème : le commentaire promet une vérification « name or type » ; le code
  ne vérifie que hash et taille. `mime_type` et `file_name` viennent du payload
  et sont enregistrés tels quels. Or le web sert ces octets **inline** avec ce
  `Content-Type` (`crates/genea-web/src/lib.rs:538-553`) : une proposition
  `StagedMedia { mime_type: "text/html", … }` sur un objet déjà présent dans le
  magasin produit du HTML rendu sur l'origine de l'application. C'est le second
  maillon de WE-2.
- Correctif : vérifier la signature binaire à l'acceptation (même contrôle que
  l'upload web), et restreindre les types servis inline.

### AP-7 — Un payload illisible rend l'écran des propositions inaccessible
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/service.rs:2465-2473`
```rust
.map(|proposal| {
    let mutation = Self::parse_proposal_mutation(&proposal)?;
    Ok(ProposalView { proposal, mutation })
})
.collect()
```
- Problème : un seul enregistrement non désérialisable (schéma d'une version
  antérieure, variante supprimée) fait échouer la liste entière : l'utilisateur
  ne peut plus voir — ni rejeter — la proposition fautive. La pagination est en
  outre figée à `PageRequest::first(100)`.
- Correctif : `Result` par élément (ou variante `Unparsable`) et `PageRequest`
  en paramètre.

### AP-8 — `tree()` émet jusqu'à trois requêtes par nœud
- Gravité : moyen · Catégorie : architecture · Statut : [r]
- Preuve : `crates/genea-application/src/service.rs:2708-2712,2812-2815`
```rust
let relationships = self
    .repository
    .relationships_for_person(&person_id, DEFAULT_PAGE)
    .await?;
```
- Problème : par nœud, `relationships_for_person`, puis `get_person`, puis
  `summary_with_events` (qui refait `events_for_person`) — jusqu'à 450
  allers-retours bloquants pour `MAX_TREE_NODES = 150`, plus la racine calculée
  deux fois. L'affichage devient perceptiblement lent sur un arbre élargi.
- Correctif : lectures par lot (`relationships_for_people`,
  `events_for_people`) et cache des `PersonSummary`.

### AP-9 — `depth` ne borne que la filiation
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/service.rs:2762-2775`
```rust
(RelationshipKind::Spousal { kind }, _, _) => (
    generation,
    up_left,
    down_left,
```
- Problème : seules les branches `ParentChild` consomment le budget ; les
  branches conjugale et fratrie le propagent intact. `tree(root, 1)` parcourt
  donc toute la composante connexe par alliances jusqu'au plafond de 150 nœuds,
  avec `truncated = true`, alors que l'appelant a demandé une génération.
- Correctif : budget latéral dédié, ou documenter que `depth` ne borne que la
  filiation.

### AP-10 — Arêtes pointant vers un nœud absent
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/service.rs:2794-2813`
```rust
edges.entry(edge_key).or_insert(TreeEdge {
    from: person_id.to_string(),
    to: other.person_id.to_string(),
...
if nodes.len() >= MAX_TREE_NODES {
    truncated = true;
    continue;
```
- Problème : l'arête est insérée avant le test du plafond et avant la
  résolution de la personne. En cas de troncature, ou si la cible est archivée
  (`get_person` renvoie `None`), `TreeView.edges` contient une arête dont une
  extrémité n'existe dans aucun `TreeNode` : un rendu qui indexe les nœuds
  dessine vers le vide ou panique.
- Correctif : n'insérer l'arête qu'après avoir inséré la cible, ou filtrer les
  arêtes orphelines avant retour.

### AP-11 — Troncature silencieuse à 500 lignes dans le détail et l'arbre
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/service.rs:39-42,927-931`
```rust
const DEFAULT_PAGE: PageRequest = PageRequest {
    limit: 500,
    offset: 0,
};
```
- Problème : `PersonDetail` et `TreeView` n'exposent aucun drapeau de
  troncature (le champ `TreeView.truncated` ne concerne que les nœuds). Une
  personne avec plus de 500 événements — courant sur un fonds importé —
  affiche un détail amputé, sans moyen de paginer.
- Correctif : exposer `total`/`truncated`, ou renvoyer un couple
  détail + requêtes paginées.

### AP-12 — La chronologie trie et compte **après** pagination
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/service.rs:2857-2886`
```rust
entries.sort_by(|left, right| {
    left.event.event.date_sort_key()
        .cmp(&right.event.event.date_sort_key())
});
```
- Problème : le tri porte sur la seule page retournée, et `undated` ne compte
  que cette page. Avec 800 événements et `limit = 100`, la « chronologie »
  affiche les 100 premiers événements dans l'ordre du dépôt, triés entre eux :
  ce ne sont pas les plus anciens, et `TimelineView.undated` est faux.
- Correctif : trier côté dépôt (`ORDER BY` sur la clé de date) ou paginer en
  mémoire après tri complet, et exposer un total.

### AP-13 — Les participants non résolus disparaissent des vues
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/service.rs:957-964`
```rust
participants: event
    .participants
    .iter()
    .filter_map(|participant| {
        summaries.get(participant.person_id.as_str()).cloned()
    })
    .collect(),
```
- Problème : `get_person` masque les personnes archivées, donc un mariage dont
  un époux est en corbeille s'affiche avec un seul conjoint, sans indication.
  `person_detail` et `timeline` (`participants_or_default`, `:3031`) font de
  même.
- Correctif : distinguer « participant absent » de « participant masqué »
  (champ `hidden_participants`).

### AP-14 — L'import JSON accepte des références vers des entités archivées
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/service.rs:1840-1847`
```rust
Ok(self.repository.get_person(id).await?.is_some())
```
- Problème : `get_person` renvoie aussi les lignes archivées, alors
  qu'`ensure_subject_exists` (`:1173`) et `ensure_media_target` (`:2374`)
  exigent `archived_at.is_none()`. On peut donc créer des entités actives
  rattachées à une personne en corbeille — état que le reste du service
  interdit.
- Correctif : appliquer le même prédicat dans les quatre helpers
  `json_*_exists`, ou documenter l'exception.

### AP-15 — `purge_entity` scanne tout le magasin média pour purger n'importe quel type
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/service.rs:838-844` (également `632`,
  `757`, `786`)
```rust
for media in &snapshot.media {
    media_targets.push((
        media.id.clone(),
        self.repository.targets_for_media(&media.id).await?,
    ));
}
```
- Problème : une requête par média du magasin, même pour purger une assertion
  et même si aucun média ne la concerne. Surtout, le `snapshot`, le calcul des
  `blockers` et le `commit` sont séparés par plusieurs allers-retours : un lien
  média créé entre-temps survit à la purge et devient une référence pendante.
- Correctif : interroger `media_links` par cible (une requête), et revérifier
  les dépendances dans la transaction.

### AP-16 — L'audit des données ne nomme pas l'approbateur, et l'acteur proposant est libre
- Gravité : moyen · Catégorie : sécurité · Statut : [r]
- Preuve : `crates/genea-application/src/actor.rs:31-33` et
  `crates/genea-application/src/service.rs:2527`
```rust
pub fn approval(proposer: &str, proposal_id: &str) -> Self {
    Self(format!("user-approved:{proposer}:{proposal_id}"))
}
```
- Problème : les entrées d'audit des données (`person.create`, …) portent cet
  acteur, où l'identité de l'humain n'apparaît jamais ; elle n'est consignée
  que dans un second enregistrement `proposal.accept`, non atomique avec la
  mutation. Et `Actor::new` accepte n'importe quelle chaîne : un orchestrateur
  qui propose avec `Actor::new("user")` produit
  `user-approved:user:<id>`, indistinguable d'une action humaine.
- Correctif : inclure l'approbateur dans l'acteur et valider le préfixe des
  acteurs proposants (`ai:` / `extension:` / `user`).

### AP-17 — `find_person_by_name` renvoie le premier résultat d'une recherche floue
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/service.rs:365-368`
```rust
pub async fn find_person_by_name(&self, query: &str) -> AppResult<Option<Person>> {
    let page = self.search_people(query, 10).await?;
    Ok(page.items.into_iter().next())
}
```
- Problème : le nom suggère une identité, l'implémentation renvoie le premier
  des 10 résultats d'une recherche par sous-chaîne. Sur « Verdier » avec des
  homonymes, l'appelant reçoit une personne arbitraire ; la CLI refuse
  explicitement l'ambiguïté (`main.rs:1697-1703`) mais pas la TUI (voir EN-6).
- Correctif : renvoyer `Vec<Person>`, et réserver un `find_exact_…` qui échoue
  sur ambiguïté.

### AP-18 — La mise à jour d'une source perd la normalisation de la création
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/service.rs:2071-2077`
```rust
source.kind = command.changes.kind;
source.title = command.changes.title;
```
- Problème : `Source::new` stocke le titre trimmé (`source.rs:127`), mais
  `update_source` affecte la chaîne brute puis `validate()`, qui ne réécrit
  rien (voir DO-16). Une source titrée « Registre » devient
  «   Registre   » après édition, espaces qui se propagent ensuite dans les
  exports. Même schéma pour `assertion.proposition`.
- Correctif : normaliser au même endroit que la création.

### AP-19 — La démonstration contourne l'horloge injectable
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/demo.rs:478-483`
```rust
let now = Utc::now();
```
- Problème : toutes les entités passent par la `Clock` injectée, sauf les
  messages de démonstration : une démo à horloge figée produit des messages
  datés de l'heure système et n'est pas reproductible.
- Correctif : exposer l'horloge du service.

### AP-20 — La règle `skip_existing` est écrite trois fois, avec des variantes divergentes
- Gravité : faible · Catégorie : lisibilité · Statut : [r]
- Preuve : 17 occurrences de `report.skipped_existing += 1;` dans
  `crates/genea-application/src/service.rs` (GEDCOM `:1235-1311`, aperçu JSON
  `:1386-1426`, import JSON `:1457-1514`)
```rust
report.imported.media_links = report
    .imported
    .media_links
    .saturating_sub(entry.targets.len());
```
- Problème : la règle « ce qui est sauté et comment le compter » est
  réimplémentée trois fois avec des symétries incomplètes, et `json_preview`
  promet un compte que l'import ne reproduit pas toujours.
- Correctif : un filtre unique partagé, et un test qui compare les deux rapports
  sur le même fichier.

### AP-21 — `update_person` réimplémente le contrôle de révision et lit l'horloge deux fois
- Gravité : faible · Catégorie : lisibilité · Statut : [r]
- Preuve : `crates/genea-application/src/service.rs:276-281` contre
  `ensure_expected_revision` (`:139`)
```rust
if person.revision != command.expected_revision {
    return Err(ApplicationError::Conflict(format!(
        "révision obsolète pour {} : attendue {}, actuelle {}",
```
- Problème : onzième copie du message de conflit, avec un format différent de
  celui utilisé partout ailleurs ; et `person.touch(self.clock.now())` puis
  `AuditEntry::new(self.clock.now(), …)` peuvent produire un `updated_at` et un
  `at` d'audit distincts pour la même opération.
- Correctif : `let now = self.clock.now();` une fois, et `ensure_expected_revision`.

### AP-22 — `user_message` réémet des messages d'implémentation
- Gravité : faible · Catégorie : lisibilité · Statut : [r]
- Preuve : `crates/genea-application/src/error.rs:37-42`
```rust
Self::Storage(error) => error.to_string(),
Self::InvalidInput(message) | Self::Conflict(message) => message.clone(),
```
- Problème : `user_message` est le canal d'affichage final (TUI, web), mais
  `Storage` y réémet un message interne anglais (`storage backend error: …`),
  et les variantes `InvalidInput`/`Conflict` véhiculent des messages des deux
  langues. Aucun test n'exerce `user_message`.
- Correctif : une table de messages utilisateur stables, le détail technique
  restant dans les logs.

### AP-23 — `PersonSummary::from_person` produit un résumé structurellement incomplet
- Gravité : faible · Catégorie : architecture · Statut : [r]
- Preuve : `crates/genea-application/src/types.rs:19-27`
```rust
pub fn from_person(person: &Person) -> Self {
    Self {
        id: person.id.to_string(),
        name: person.display_name().to_owned(),
        sex: person.sex.as_ref().map(ToString::to_string),
        birth: None,
        death: None,
    }
}
```
- Problème : deux constructions coexistent pour le même type — celle-ci, sans
  dates, et `summary_with_events` (`service.rs:3010`). Un appelant qui utilise
  le constructeur public obtient des dates toujours vides, sans que le type ne
  le signale.
- Correctif : rendre `from_person` privée ou la renommer explicitement.

## Couverture de tests de l'application

Points précis non couverts, tous liés à un constat ci-dessus :

- acceptation concurrente d'une proposition (AP-1, AP-2) : le seul test est un
  rejeu séquentiel ;
- `ProposalStatus::Failed` (AP-3) : aucune occurrence dans les tests ;
- payload de proposition illisible (AP-7) : jamais construit ;
- `create_staged_media`/`StagedMedia` (AP-6) : aucune occurrence, le chemin
  média proposé par l'IA n'est pas testé dans ce crate ;
- troncature de l'arbre, `MAX_TREE_NODES`, `depth` hors bornes, arêtes
  orphelines (AP-8 à AP-11) : seuls 9 nœuds de démonstration sont utilisés ;
- `timeline` sans personne et sémantique d'`undated` (AP-12) ;
- mise à jour d'une entité archivée (`require_active_*`) : chemin d'erreur
  central, non testé ;
- purge des types `Event`, `Relationship`, `Source`, `Assertion` (AP-15) : seul
  `Person` et `Media` sont exercés ;
- `export_portable_limited` et le dépassement de budget média ;
- échec de `commit` en cours d'import (rollback + `cleanup_media_keys`) : le
  seul point où des blobs peuvent fuiter, jamais injecté en erreur ;
- `ApplicationError::user_message` (AP-22) : aucune assertion textuelle.
