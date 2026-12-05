# 02 — Domaine (`genea-domain`)

Périmètre lu : les 11 fichiers de `crates/genea-domain/src` (2 717 lignes),
intégralement.

## Ce qui est solide

- Bornes centralisées et réellement appliquées par les six entités :
  `validate_metadata` (128 entrées, clés ≤ 128 octets, valeurs ≤ 4 096) et
  `validate_optional_text`/`validate_required_text` (`lib.rs:47-94`).
- Validation calendaire sérieuse et redondante : `days_in_month`,
  `is_leap_year` puis contre-vérification `NaiveDate::from_ymd_opt`
  (`date.rs:80-93`), avec tests de bissextilité séculaire.
- Refus des schémas d'URL autres que `http(s)`/`file`, testé contre
  `javascript:` (`source.rs:150-163`, `source.rs:191-204`).
- Durcissement média côté domaine : nom de fichier sans séparateur, empreinte
  SHA-256 en 64 hexadécimaux minuscules, test de traversée `../secret.pdf`
  (`media.rs:162-198`, `media.rs:245-258`).

## Constats

### DO-1 — `Relationship::validate` ne contrôle jamais la borne haute d'une date
- Gravité : élevé · Catégorie : correction · Statut : [v]
- Preuve : `crates/genea-domain/src/relationship.rs:398-403` contre
  `crates/genea-domain/src/event.rs:297-303`
```rust
if let Some(date) = &self.start_date {
    date.from.validate()?;
}
if let Some(date) = &self.end_date {
    date.from.validate()?;
}
```
- Problème : seul `date.from` est validé, jamais `date.to`, alors que
  `Event::validate` valide les deux. Deux chemins de validation divergent pour
  la même structure : un `start_date` de type `Between` avec un `to` invalide
  (`{year: 0, month: 13, day: 40}`) traverse `Relationship::validate()`,
  `service.rs:2034`, puis est persisté et réémis en GEDCOM. Atteignable par
  import JSON portable et par proposition du modèle (désérialisation, cf. DO-2).
- Correctif : une `GenealogicalDate::validate()` unique, appelée par `Event`,
  `Relationship` et les commandes.

### DO-2 — Les invariants du domaine sont contournables par désérialisation
- Gravité : moyen · Catégorie : sécurité · Statut : [v]
- Preuve : `crates/genea-domain/src/date.rs:45-50` et `crates/genea-domain/src/ids.rs:18-20`
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CalendarDate {
    pub year: i32,
    pub month: Option<u8>,
    pub day: Option<u8>,
}
```
```rust
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct $name(String);
```
- Problème : `new()`/`validate()` sont la seule porte d'entrée des invariants,
  mais les champs de `CalendarDate` sont publics et `Deserialize` est dérivé ;
  les identifiants sont `#[serde(transparent)]` avec `Deserialize` dérivé. Donc
  `{"year":0,"month":13,"day":40}` et `"id": ""` se désérialisent sans erreur,
  et `Person::validate()` ne contrôle jamais son propre `id`. Aucune
  `GenealogicalDate::validate()` n'existe pour revalider un intervalle en bloc.
- Correctif : champs privés + accesseurs, `#[serde(try_from = "…")]` qui
  rappelle `new()`, et vérification de `self.id` dans chaque `validate()`.

### DO-3 — `from_trusted` dit l'inverse de son usage réel
- Gravité : moyen · Catégorie : sécurité · Statut : [v]
- Preuve : `crates/genea-domain/src/ids.rs:41-45`, appelé par
  `crates/genea-application/src/gedcom.rs:443-445`
```rust
/// Builds an identifier from already validated external data.
///
/// Prefer [`Self::new`] at trust boundaries and when importing.
pub fn from_trusted(value: impl Into<String>) -> Self {
```
```rust
fn person_id(xref: &str) -> PersonId {
    PersonId::from_trusted(format!("gedcom-{xref}"))
}
```
- Problème : la valeur vient d'un fichier GEDCOM fourni par l'utilisateur et
  n'est jamais bornée (ni 200 octets, ni absence d'espaces ou de retours
  ligne). Un xref de plusieurs mégaoctets traverse tout le pipeline comme clé
  primaire, dupliquée en base, dans l'audit et dans les exports ; un xref
  contenant `/` ou `"` produit des identifiants utilisés tels quels dans des
  segments d'URL. L'exporteur, lui, filtre (`gedcom_export.rs:139-149`) — c'est
  cette asymétrie qui révèle le défaut.
- Correctif : passer par `new()` et, en cas d'échec, dériver un identifiant sûr
  (`gedcom-record-<n>`) en émettant un avertissement.

### DO-4 — `trim_start_matches("other:")` tronque un label à chaque relecture
- Gravité : moyen · Catégorie : correction · Statut : [v]
- Preuve : `crates/genea-domain/src/person.rs:46` (même motif en
  `person.rs:110`, `event.rs:59,199`, `media.rs:42`, `source.rs:51`,
  `relationship.rs:154,191,227,274`)
```rust
other if other.starts_with("other:") => {
    Self::Other(other.trim_start_matches("other:").to_owned())
}
```
- Problème : `trim_start_matches` retire **toutes** les occurrences du préfixe.
  `NameKind::Other("other:foo")` produit le code `other:other:foo`, relu comme
  `Other("foo")` : le label saisi est amputé à chaque cycle
  stockage→relecture, sans erreur ni trace.
- Correctif : `strip_prefix("other:").unwrap_or(other)`, plus un test
  d'aller-retour `from_code(&x.code()) == x` par variante `Other`.

### DO-5 — Deux chiffres d'année acceptés comme années 1 à 99
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-domain/src/date.rs:290` avec la borne
  `if !(1..=9999).contains(&self.year)` en `date.rs:62`
```rust
return match parts.as_slice() {
    [year] => CalendarDate::new(*year, None, None),
    [month, year] => CalendarDate::new(*year, Some(to_month(*month)?), None),
```
- Problème : `"12/05/90"` devient le 12 mai de l'an 90, indiscernable d'une
  date antique et sans avertissement ; sur un import de saisies manuscrites,
  cela crée des dates fausses mais « valides ».
- Correctif : refuser une année < 100 dans les formes à séparateurs, ou exiger
  une désambiguïsation explicite.

### DO-6 — `Sex::parse_user` : « féminin » non reconnu face à « masculin »
- Gravité : moyen · Catégorie : correction · Statut : [v]
- Preuve : `crates/genea-domain/src/person.rs:121-127`
```rust
"f" | "femme" | "female" => Self::Female,
"m" | "homme" | "male" | "masculin" => Self::Male,
...
other => Self::Other(other.to_owned()),
```
- Problème : `"masculin"` produit `Male`, `"féminin"` tombe dans
  `Other("féminin")` — donc un code stocké `other:féminin` différent, et une
  information identique rendue différemment selon l'orthographe. La branche par
  défaut n'est pas bornée en longueur, contrairement à
  `ParticipantRole::parse_user` (`event.rs:215`), et `from_code("other:")`
  construit `Other("")` dont l'affichage est vide.
- Correctif : compléter les synonymes, borner la branche `Other`, rejeter
  `"other:"` seul.

### DO-7 — L'invariant « `to` seulement pour `Between` » et l'ordre des bornes ne sont pas vérifiés
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-domain/src/date.rs:171-178` (seul contrôle d'ordre,
  dans le constructeur) et `date.rs:352-358` (repli d'affichage)
```rust
DateQualifier::Between => {
    if let Some(to) = self.to {
        write!(f, "entre {} et {}", self.from, to)
    } else {
        write!(f, "après {}", self.from)
```
- Problème : `between()` garantit `to = Some(...)` et `from <= to`, mais rien
  ne revalide ces règles sur une valeur désérialisée ou construite par
  littéral (usage répandu hors du crate, champs publics : `gedcom.rs:375`,
  `gedcom_export.rs:565-583`). Un `Between` sans borne haute s'affiche
  « après 1900 » — perte de sens silencieuse — et un intervalle inversé est
  accepté puis trié sur `from`.
- Correctif : porter ces deux règles dans `GenealogicalDate::validate()`.

### DO-8 — `sort_key` ignore le qualifier : « avant 1812 » et « 1812 » sont égaux
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-domain/src/date.rs:193-198`, consommé par
  `event.rs:331-334` et stocké par `crates/genea-storage-sqlite/src/write.rs:193`
```rust
pub fn sort_key(&self) -> String {
    self.from.sort_key()
}
```
- Problème : la clé ne dépend que de `from`, donc `Before`, `After`, `Between`
  et `About` sont indiscernables. Une mort « avant 1812 » (peut-être 1750) et
  un fait daté 1812 sont ordonnés à égalité dans toute chronologie affichée ou
  indexée.
- Correctif : clé composite `(from, rang du qualifier, to)` ou renommage
  explicite en `start_sort_key` pour ne pas sur-promettre.

### DO-9 — La désérialisation d'identifiants n'est jamais revalidée
- Gravité : moyen · Catégorie : sécurité · Statut : [v]
- Preuve : voir DO-2 ; `Person::validate()` en `person.rs:188-216` ne teste pas
  `self.id`, non plus que `Source::validate()` et `Media::validate()`.
- Problème : un import JSON avec `"id": ""` ou un identifiant de 300 octets
  passe `json_import.rs:141`, puis rend ambiguë toute recherche ou tout `GET`
  par identifiant.
- Correctif : voir DO-2.

### DO-10 — Le `?` d'incertitude n'est pas géré sur les intervalles
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-domain/src/date.rs:229-232` contre `:241-243`
```rust
} else if let Some((start, end)) = split_range(&lowered) {
    let from = parse_calendar_date(start)?;
    let to = parse_calendar_date(end)?;
```
- Problème : `"entre 1900 et 1910?"` — saisie naturelle — part dans
  `split_range`, donne `end = "1910?"` et échoue avec `invalid year '1910?'`.
  L'utilisateur ne peut pas qualifier un intervalle d'incertain.
- Correctif : normaliser `?` sur l'entrée entière avant la détection du
  qualifier.

### DO-11 — Participants surnuméraires acceptés sur une relation à deux rôles
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-domain/src/relationship.rs:379-384` (borne max 32 en
  `:351`)
```rust
RelationshipKind::Spousal { .. } => {
    if roles.get(&RelationshipRole::Spouse) != Some(&2) {
```
- Problème : trois participants dont un `Other` sont acceptés sur une relation
  conjugale. Or les consommateurs supposent exactement deux participants :
  `service.rs:2720-2723` prend le premier participant différent du courant
  comme « l'autre », et rattacherait le mauvais nœud dans l'arbre.
- Correctif : exiger `participants.len() == 2` pour `ParentChild`, `Spousal` et
  `Sibling`.

### DO-12 — Aucun invariant d'acyclicité sur la filiation
- Gravité : moyen · Catégorie : architecture · Statut : [r]
- Preuve : `crates/genea-domain/src/relationship.rs:345-363`
```rust
pub fn validate(&self) -> Result<(), DomainError> {
    if self.participants.len() < 2 {
```
- Problème : la validation est strictement intra-enregistrement ; A parent de B
  et B parent de A sont acceptés et persistés. Le rendu se protège par un
  `expanded` local (`service.rs:2705`), ce qui masque le cycle sans le corriger,
  et les exports propagent l'incohérence.
- Correctif : exposer une vérification de chemin (`would_create_cycle`) avant
  écriture, ou documenter que l'invariant est porté par l'application — et le
  tester.

### DO-13 — Des champs libres exportés en une ligne acceptent des sauts de ligne
- Gravité : moyen · Catégorie : sécurité · Statut : [v]
- Preuve : `crates/genea-domain/src/lib.rs:76-93`
```rust
pub(crate) fn validate_required_text(
    field: &str,
    value: &str,
    max_len: usize,
) -> Result<String, DomainError> {
    let trimmed = value.trim();
```
- Problème : aucune validation ne refuse les caractères de contrôle. Un nom ou
  un titre contenant `\n` traverse le domaine, puis l'export GEDCOM l'écrit
  tel quel (l'échappement `escape()` ne traite que `@`, voir IE-1) : la ligne
  suivante devient un enregistrement GEDCOM. C'est le maillon amont du constat
  IE-1.
- Correctif : refuser `\n`, `\r` et `\0` dans `validate_required_text` pour les
  champs destinés à une ligne unique.

### DO-14 — `revision` sature à `u32::MAX` et la détection de conflit s'arrête
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-domain/src/person.rs:234-237`
```rust
pub fn touch(&mut self, now: DateTime<Utc>) {
    self.updated_at = now;
    self.revision = self.revision.saturating_add(1);
}
```
- Problème : au-delà de 4 294 967 295 modifications, deux éditions concurrentes
  portent la même révision et la seconde écrase la première sans conflit
  détecté, contrairement à ce que documente le champ.
- Correctif : `u64`, ou `checked_add` avec erreur explicite.

### DO-15 — `storage_key` de média validé plus faiblement que `file_name`
- Gravité : faible · Catégorie : sécurité · Statut : [r]
- Preuve : `crates/genea-domain/src/media.rs:174` contre `:179-184`
```rust
let storage_key = validate_required_text("media storage key", &self.storage_key, 500)?;
if storage_key.chars().any(char::is_control) {
```
- Problème : `file_name` refuse `/` et `\`, `storage_key` n'interdit ni `..`,
  ni `/`, ni `\`, alors que la doc le présente comme « never a user-supplied
  path ». Aujourd'hui `LocalMediaStore::object_path` revalide strictement
  (`genea-media-local/src/lib.rs:37-54`), donc pas d'exploit, mais tout autre
  `MediaStore` hérite d'une clé non fiable.
- Correctif : valider la clé au format du magasin (`xx/<64 hex>`).

### DO-16 — `validate()` jette sa valeur trimmée : deux objets équivalents divergent
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-domain/src/source.rs:127` contre `:145`
```rust
pub fn validate(&self) -> Result<(), DomainError> {
    validate_required_text("source title", &self.title, 1000)?;
```
- Problème : `validate_required_text` retourne la forme trimmée, ignorée ici.
  Un `Source` construit par littéral ou désérialisé avec `"  Registre  "` est
  validé et persisté avec ses espaces, alors que `Source::new` stocke
  `"Registre"`. Même schéma pour `Media` et `PersonName`.
- Correctif : normaliser à une seule porte (désérialisation ou stockage) ou
  rendre le trim explicite via une méthode `normalized()`.

### DO-17 — Un test dont le nom ne décrit pas ce qu'il vérifie
- Gravité : faible · Catégorie : tests · Statut : [r]
- Preuve : `crates/genea-domain/src/relationship.rs:497-506`
```rust
fn people_cannot_relate_to_themselves() {
    let result = Relationship::new(
```
- Problème : le test passe grâce au dédoublonnage des `person_id`
  (`:356-363`), pas grâce à une règle d'auto-relation ; la vraie configuration
  d'auto-filiation (`Parent` + `Child` sur la même personne) n'est pas couverte.
- Correctif : renommer le test ou ajouter le cas `Parent`/`Child` identique.

### DO-18 — Messages de validation anglais affichés tels quels, à côté de messages français
- Gravité : faible · Catégorie : lisibilité · Statut : [r]
- Preuve : `crates/genea-domain/src/error.rs:27-35`
```rust
Self::Validation(message) | Self::InvalidDate(message) => message.clone(),
Self::UnknownValue { kind, value } => format!("valeur inconnue pour {kind} : {value}"),
```
- Problème : `user_message()` alimente directement la TUI et le web
  (`crates/genea-tui/src/lib.rs:575`, `service.rs:2559`) mais restitue des
  messages techniques anglais (« a person must have at least one recorded
  name ») à côté d'une branche française.
- Correctif : séparer message technique (logs) et message utilisateur stable.

## Couverture de tests du domaine

Trois cents lignes de tests unitaires pour 2 717 lignes de code, avec des trous
précis :

- `lib.rs` : **zéro test** sur les bornes de `validate_metadata` /
  `validate_optional_text` / `validate_required_text`.
- `ids.rs` : `from_trusted`, le padding (`" p1 "`) et la désérialisation de
  `""` ne sont pas testés (DO-2, DO-3).
- `date.rs` : aucun test de sérialisation, ni des bornes 1/9999/0, ni du `?` sur
  intervalle, ni des années à deux chiffres ; les formes documentées `~1900`,
  `about`, `between … and` ne sont pas couvertes (DO-5, DO-10).
- `person.rs` : aucun test de `Sex::parse_user`/`from_code`/`NameKind::from_code`
  — donc DO-4 et DO-6 sont invisibles.
- `relationship.rs` : aucun test des dates `start_date`/`end_date` (DO-1), ni
  des participants surnuméraires (DO-11).
- `event.rs` : aucun test de `Place::validate` (coordonnées hors bornes, `NaN`).
- Aucun test d'intégration propre au crate : les invariants ne sont exercés
  qu'indirectement.

Premier correctif à faible coût : un test de table sur les formes de date
documentées et un test d'aller-retour serde par type d'entité.
