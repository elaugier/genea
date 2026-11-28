# Modèle de domaine

Le crate `genea-domain` ne dépend d'aucune base de données, d'aucun réseau et
d'aucune interface. Il encode ce qu'un généalogiste affirme sur des personnes,
des événements, des relations, des sources et des médias, y compris
l'incertitude et les contradictions.

## Identifiants

Les identifiants (`PersonId`, `EventId`, `RelationshipId`, `SourceId`,
`AssertionId`, `MediaId`) sont des chaînes opaques :

- non vides, au plus 200 octets, stables et sérialisables ;
- générées en UUIDv7 par l'application ;
- le domaine n'impose aucun format, ce qui permet de préserver les
  identifiants d'un système importé ;
- `from_trusted` existe pour les données déjà validées, mais `new` reste la
  voie recommandée aux frontières de confiance.

`EntityKind` énumère les types auditables et recherchables : `person`, `event`,
`relationship`, `source`, `assertion`, `media`, `conversation`, `proposal`,
`extension`.

## Personne

```rust
Person {
    id: PersonId,
    names: Vec<PersonName>,
    sex: Option<Sex>,
    notes: Option<String>,
    metadata: Metadata,
    created_at, updated_at, revision,
}

PersonName {
    value: String,
    kind: NameKind,        // birth, married, aka, nickname, religious, other
    is_primary: bool,
}
```

Règles :

- une personne peut exister sans date de naissance, sans date de décès, sans
  sexe connu et sans parents connus ;
- au moins un nom est requis (32 au plus) et au plus un nom peut être primaire ;
- les noms sont bornés (500 octets) et les notes à `MAX_TEXT_LEN` (100 000) ;
- `Sex` vaut `Female`, `Male`, `Intersex` ou `Other(label)` ; l'absence
  d'information est représentée par `None`, jamais inventée ;
- `metadata` est une carte bornée (128 entrées, clés ≤ 128 octets, valeurs
  ≤ 4096 octets).

`display_name()` renvoie le nom primaire, ou le premier nom disponible.

## Événement

```rust
Event {
    id: EventId,
    kind: EventKind,
    date: Option<GenealogicalDate>,
    place: Option<Place>,
    participants: Vec<EventParticipant>,
    description: Option<String>,
    metadata, created_at, updated_at, revision,
}
```

`EventKind` : `Birth`, `Death`, `Marriage`, `Divorce`, `Baptism`, `Burial`,
`Residence`, `Occupation`, `MilitaryService`, `Migration`, `Custom(label)`.

`ParticipantRole` : `Subject`, `Spouse`, `Parent`, `Child`, `Witness`,
`Officiant`, `Informant`, `Other(label)`.

Un événement peut ne pas avoir de date ni de lieu. Les participants sont des
références à des personnes avec un rôle ; un mariage n'est pas déduit d'un
arbre, il est explicite.

## Relations

Une relation est une entité indépendante, avec ses propres dates, notes,
métadonnées et provenance. Plusieurs relations de natures différentes peuvent
coexister entre les mêmes personnes.

```rust
Relationship {
    id: RelationshipId,
    kind: RelationshipKind,
    participants: Vec<RelationshipParticipant>,
    start_date: Option<GenealogicalDate>,
    end_date: Option<GenealogicalDate>,
    notes: Option<String>,
    metadata, created_at, updated_at, revision,
}
```

`RelationshipKind` :

- `ParentChild { kind }`, avec `ParentChildKind` : `Biological`, `Adoptive`,
  `Step`, `Foster`, `Guardian`, `Unknown`, `Other(label)` ;
- `Spousal { kind }`, avec `SpousalKind` : `Marriage`, `CivilUnion`,
  `Partnership`, `Informal`, `Unknown`, `Other(label)` ;
- `Sibling { kind }`, avec `SiblingKind` : `Full`, `Half`, `Adoptive`, `Step`,
  `Unknown`, `Other(label)` ;
- `Other { label }`.

`RelationshipRole` : `Parent`, `Child`, `Spouse`, `Sibling`, `Other(label)`.

Une relation parent/enfant exige un participant `Parent` et un participant
`Child`. Une relation conjugale ou de fratrie exige deux rôles compatibles.
La nature (biologique, adoptive, demi-fratrie, etc.) est une affirmation
explicite, pas une déduction de l'affichage.

## Dates généalogiques

```rust
CalendarDate { year: i32, month: Option<u8>, day: Option<u8> }

GenealogicalDate {
    from: CalendarDate,
    to: Option<CalendarDate>,
    qualifier: DateQualifier,
    original: Option<String>,
}
```

`DateQualifier` : `Exact`, `About`, `Before`, `After`, `Between`.

- `year` est contraint à `1..=9999` ;
- les mois, jours et années bissextiles sont validés ;
- une date `Between` exige `from <= to` ;
- `original` conserve la formulation de la source (« le 12 avril 1932 »,
  « vers 1800 ») sans prétendre à une précision absente ;
- `sort_key()` fournit une clé de tri stable, les composantes inconnues triant
  avant les composantes connues.

Aucune date manquante n'est remplacée par une date inventée.

## Source

```rust
Source {
    id: SourceId,
    kind: SourceKind,
    title: String,
    archive_reference: Option<String>,
    url: Option<String>,
    notes: Option<String>,
    metadata, created_at, updated_at, revision,
}
```

`SourceKind` : `CivilRegister`, `ParishRegister`, `Archive`, `Document`,
`Photograph`, `OralTestimony`, `Publication`, `Database`, `Other(label)`.

Une source décrit un document, un registre, un témoignage ou une publication.
Elle n'est pas elle-même une preuve : c'est une assertion qui relie une
proposition à une ou plusieurs sources.

## Assertion, hypothèse et contradiction

```rust
Assertion {
    id: AssertionId,
    subject: SubjectRef,          // Person | Event | Relationship | Media
    proposition: String,
    status: AssertionStatus,
    source_ids: Vec<SourceId>,
    author: Option<String>,
    confidence: Option<u8>,       // 1..=100
    created_at, updated_at, revision,
}
```

`AssertionStatus` :

- `Documented` : soutenue par au moins une source identifiée ;
- `Hypothetical` : hypothèse de travail, pas encore sourcée ;
- `Disputed` : contredite par une autre assertion ou source ;
- `Refuted` : rejetée explicitement par le chercheur, conservée pour la trace ;
- `Uncertain` : provenance connue, interprétation incertaine.

Une assertion n'est pas fusionnée avec ses concurrentes. Deux assertions
contradictoires coexistent ; c'est cette coexistence qui rend l'incertitude
visible. `confidence` est un indice optionnel, pas un substitut au statut ni à
la provenance. Le texte de la proposition est libre dans ce MVP ; un champ
typé (attribut, valeur) pourra être ajouté sans supprimer ce record.

## Média

```rust
Media {
    id: MediaId,
    kind: MediaKind,             // photograph, document_scan, audio, video, map, other
    mime_type: String,
    file_name: String,
    storage_key: String,         // clé opaque du magasin, jamais un chemin utilisateur
    content_hash: String,        // SHA-256 minuscule
    byte_size: u64,
    caption: Option<String>,
    metadata, created_at, updated_at, revision,
}
```

`MediaTarget` : `Person`, `Event`, `Source`, `Assertion`.

Les octets sont stockés par le magasin de médias, pas dans SQLite. Le domaine
ne connaît que la clé et l'empreinte. Les liens média → cible sont explicites.

## Provenance, révision et audit

Chaque entité structurée porte :

- `created_at` et `updated_at` (UTC) ;
- `revision`, entière et monotone, utilisée pour le contrôle de concurrence
  optimiste ;
- `archived_at` et `archive_reason`, absents dans l'espace de travail actif et
  renseignés lorsque l'entité est placée dans la corbeille ;
- éventuellement `metadata` et des champs de notes.

L'archivage est une suppression logique : les listes, recherches et vues de
dépendances masquent l'entité, tandis que les exports portables complets la
conservent pour permettre restauration et audit. La purge physique est une
opération distincte, explicitement confirmée, et ne modifie pas les anciennes
sauvegardes ou exports.

La provenance détaillée vit dans deux endroits complémentaires :

1. les `Assertion` et leurs `source_ids`, pour le raisonnement généalogique ;
2. le journal `audit_log`, pour savoir **qui** a fait **quoi** et **quand**,
   y compris les propositions acceptées par un humain.

## Invariants et validation

Le domaine applique notamment :

- texte requis non vide et borné ;
- au moins un nom, au plus un nom primaire ;
- relation de 2 à 32 participants, chaque personne une seule fois ;
- participants de relation compatibles avec le type de relation ;
- dates valides et intervalles cohérents ;
- métadonnées bornées ;
- identifiants non vides.

Les erreurs sont typées (`DomainError`) et destinées soit à la validation
interne, soit à un message utilisateur (`user_message()`), sans exposer de
détails d'implémentation.
