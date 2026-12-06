# 08 — Import et export (`gedcom.rs`, `gedcom_export.rs`, `json_import.rs`)

Périmètre lu : `crates/genea-application/src/gedcom.rs` (1 317 lignes, tests
unitaires inclus), `gedcom_export.rs` (878 lignes), `json_import.rs`,
`tests/application.rs`, `tests/e2e/tests/{gedcom_roundtrip,full_workflow}.rs`.

## Ce qui est solide

- **Bornes explicites, appliquées avant la construction de l'arbre et testées** :
  `MAX_GEDCOM_BYTES`, `MAX_GEDCOM_LINES`, `MAX_GEDCOM_NODES` sont vérifiés dans
  `parse` avant `parse_raw_lines`, avec un test dédié
  (`gedcom.rs:37-39,962-992,1280-1300`), et la récursion de
  `merge_continuations` est bornée par le niveau `u8`.
- **Aucun `unwrap`, `expect`, indexation nue ni transtypage non vérifié dans le
  code de production des trois fichiers** : les erreurs du domaine deviennent
  des avertissements (`événement {tag} ignoré : {error}`, `gedcom.rs:573`), et un
  fichier tronqué ou hostile produit un avertissement, jamais une panique.
- **Atomicité réelle** : tout l'import tient dans un `WriteBatch` unique commité
  en une transaction `Immediate` (`service.rs:1326`), et un réimport en conflit
  laisse les compteurs inchangés (`tests/application.rs:318-330`).
- **Import JSON strict sur l'essentiel** : format et version validés avant
  lecture (`json_import.rs:84-95`), doublons d'identifiants rejetés par type
  (`:110-142`), chaque entité repassée par `validate()`, intégrité binaire
  vérifiée par taille et SHA-256 (`:178-196`).
- `LocalMediaStore::object_path` n'accepte qu'une clé `<2 hex>/<64 hex>` : un
  `storage_key` hostile ne peut pas désigner un fichier hors du magasin.

## Constats

### IE-1 — L'échappement GEDCOM ne traite que `@` : un saut de ligne forge un enregistrement
- Gravité : élevé · Catégorie : sécurité · Statut : [v]
- Preuve : `crates/genea-application/src/gedcom_export.rs:68-71`
```rust
/// Escapes a literal `@` as `@@` (GEDCOM 5.5.1 rule for data values).
fn escape(value: &str) -> String {
    value.replace('@', "@@")
}
```
- Problème : `escape` est appliqué à `NAME` (`:397`), `PLAC` (`:158`), `TITL`
  (`:512`), `REPO` (`:514`), `TYPE` (`:421`), mais ne neutralise pas `\n`, et le
  domaine n'interdit aucun caractère de contrôle (DO-13). Une personne nommée
  `Jean\n0 @I99@ INDI` — créable depuis l'UI web, la TUI, la CLI ou un import
  JSON — produit à l'export deux enregistrements au lieu d'un. Réimportés, ils
  créent une personne fantôme et faussent les liens `FAM`.
- Correctif : refuser `\n`/`\r`/`\0` dans les champs exportés en une ligne (au
  domaine, DO-13) et, en défense, les remplacer par une espace dans `escape`.

### IE-2 — Aucun déséchappement de `@@` à l'import : corruption croissante à chaque aller-retour
- Gravité : élevé · Catégorie : correction · Statut : [v]
- Preuve : `crates/genea-application/src/gedcom.rs:173` — et aucune occurrence de
  `replace("@@", "@")` dans tout le crate (vérifié par `grep`)
```rust
let value = parts.next().unwrap_or_default().trim().to_owned();
```
- Problème : l'export double `@` en `@@`, l'import ne fait jamais l'opération
  inverse. Une note « voir @I1@ » devient `voir @@I1@@`, puis
  `voir @@@@I1@@@@` au cycle suivant. Le test
  `round_trips_through_the_importer` (`gedcom_export.rs:790-820`) ne contient
  aucun `@` dans ses données, donc il ne détecte rien.
- Correctif : dé-échapper `@@` → `@` sur les valeurs de données à la lecture, et
  ajouter un test de round-trip avec un `@` littéral dans nom, note et titre.

### IE-3 — Les identifiants `gedcom-e<n>` sont numérotés dans l'ordre d'extraction : `--skip-existing` saute des données modifiées
- Gravité : élevé · Catégorie : correction · Statut : [v]
- Preuve : `crates/genea-application/src/gedcom.rs:565-568` (`gedcom-r<n>` et
  `gedcom-a<n>` ont le même schéma)
```rust
let id = EventId::from_trusted({
    self.next_event += 1;
    format!("gedcom-e{}", self.next_event)
});
```
- Problème : les identifiants ne dépendent ni du contenu ni de l'enregistrement
  porteur, mais d'un compteur global d'extraction. Scénario : on importe `A.ged`
  (I1 → `e1` = naissance, `e2` = décès), puis on corrige le fichier en ajoutant
  une naissance à I1 : le décès de I1 devient `e2` et celui de I2 devient `e3`.
  Le réimport avec `--skip-existing` voit que `e2` existe, **saute
  silencieusement** le décès corrigé de I1, ne crée jamais `e3`, et la base
  conserve l'ancienne association. Seul `report.skipped_existing` augmente, sans
  un mot d'avertissement.
- Correctif : dériver l'identifiant de la position dans l'enregistrement porteur
  (`gedcom-<xref>-e<n>`) et signaler comme conflit toute collision d'identifiant
  dont le contenu diffère.

### IE-4 — `CONT` devient une espace et `CONC` est rogné : les notes perdent leur structure
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/gedcom.rs:235-240` (le test
  `:1261-1265` entérine le comportement : `Some("first line second line")`)
```rust
let piece = nodes[child].value.trim().to_owned();
if !piece.is_empty() {
    if tag == "CONT" && !nodes[index].value.is_empty() {
        nodes[index].value.push(' ');
```
- Problème : `CONT` signifie « nouvelle ligne » et `CONC` « concaténation sans
  séparateur » ; ici `CONT` est fondu en espace et chaque fragment est `trim()`é.
  Une note `a\nb` devient `a b`, une ligne vide disparaît, et un découpage
  colonne typique (`1 NOTE …fils de Jean` + `2 CONC  Dupont`) recolle en
  `JeanDupont`.
- Correctif : `'\n'` pour `CONT` (en conservant les lignes vides), concaténation
  brute sans `trim()` pour `CONC`, et un aller-retour multi-lignes en test.

### IE-5 — Les xrefs `FAM` échappent à `allocate_xref` et peuvent entrer en collision
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/gedcom_export.rs:235-236` contre
  `:194-207` et `:124-137`
```rust
families.push(Family {
    xref: format!("F{}", families.len() + 1),
```
- Problème : les xrefs de personnes et de sources passent par `allocate_xref`
  et sont enregistrés dans `used` ; ceux des familles sont calculés directement
  et n'y sont jamais ajoutés. Une personne importée dont la métadonnée
  `gedcom.xref` vaut `@F1@` (les xrefs `F*` pour des `INDI` existent dans des
  exports tiers) produit `0 @F1@ INDI` et `0 @F1@ FAM` : fichier invalide, et au
  réimport `by_xref` ne retient que le premier nœud, donc `1 FAMS @F1@` ne
  résout plus la famille.
- Correctif : réserver aussi les xrefs de famille via `allocate_xref`.

### IE-6 — Aucune détection de xref dupliqué : l'import entier échoue sur une erreur de stockage
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/gedcom.rs:999-1003`
```rust
let mut by_xref: HashMap<String, usize> = HashMap::new();
for (index, node) in nodes.iter().enumerate() {
    if let Some(xref) = &node.xref {
        by_xref.entry(xref.clone()).or_insert(index);
```
- Problème : deux `0 @I1@ INDI` (ou deux `0 @@ INDI`, qui donnent tous deux
  l'identifiant `gedcom-`) produisent deux `Person` de même identifiant dans le
  même `WriteBatch` : la violation de clé primaire fait échouer **tout**
  l'import, avec une erreur de stockage brute, alors que le module promet
  « Everything else is reported as a warning » (`:11`). `--skip-existing` ne
  protège pas, car la vérification interroge la base, pas le lot en cours.
  L'importeur JSON, lui, rejette explicitement les doublons
  (`json_import.rs:198-206`) : l'asymétrie est nette.
- Correctif : détecter les xrefs dupliqués et vides pendant la construction de
  `by_xref` et les traiter en avertissement.

### IE-7 — `resolve_person` scanne linéairement toutes les personnes : complexité quadratique
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/gedcom.rs:782-787`
```rust
fn resolve_person(ctx: &Context<'_>, xref: &str) -> Option<PersonId> {
    let id = Context::person_id(xref);
    ctx.people.iter().any(|person| person.id == id)
```
- Problème : appelé pour chaque `HUSB`/`WIFE`/`CHIL` de chaque `FAM`
  (`:826-845`), donc en O(personnes × pointeurs). Avec 100 000 personnes et
  50 000 familles — bien en dessous des limites annoncées de 500 000 nœuds —
  cela représente ~1,5·10¹⁰ comparaisons de chaînes dans un seul aperçu : le
  parseur « borné » peut saturer un cœur pendant des minutes, y compris en
  `--dry-run` et depuis `POST /api/files/gedcom/preview`.
- Correctif : un `HashSet<PersonId>` construit une fois (ou réutiliser
  `by_xref`), test d'appartenance en O(1).

### IE-8 — La déduplication des couples est sensible à l'ordre `HUSB`/`WIFE`
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/gedcom.rs:856-860`
```rust
let key = (
    left.as_str().to_owned(),
    right.as_str().to_owned(),
    "spousal".to_owned(),
);
```
- Problème : la clé dépend de l'ordre des conjoints. Deux `FAM` décrivant le
  même couple avec les rôles inversés créent deux relations conjugales
  distinctes, ce qui duplique statistiques et citations. Le test
  `duplicate_family_links_are_emitted_once` (`:1267-1276`) ne couvre que
  l'ordre identique.
- Correctif : normaliser la clé en triant les identifiants, et tester l'ordre
  inverse.

### IE-9 — L'export annonce signaler les pertes, mais en perd plusieurs en silence
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/gedcom_export.rs:5-7` (contrat) contre
  `:304-306` (code)
```rust
//! Everything without a GEDCOM counterpart (media,
//! sibling and generic relationships, name kinds, assertion statuses) is
//! reported as a warning instead of being silently dropped.
```
- Problème : `bundle.media` n'est jamais parcouru (le mot `media` n'apparaît
  qu'en tête et dans un test) ; les `NameKind` ne sont ni écrits ni signalés
  (tous les noms sortent en `1 NAME`, et l'importeur les reclasse
  `Birth`/`Other("gedcom")` avec `is_primary` sur le premier,
  `gedcom.rs:652-660`) ; seul `assertion.source_ids` est lu, `status` et
  `confidence` disparaissent. Le test e2e `gedcom_roundtrip.rs:43-51` attend
  exactement 2 avertissements alors que la démo contient 1 média et 4
  assertions : il **entérine** la perte silencieuse.
- Correctif : pousser un avertissement par média ignoré, par personne à noms
  multiples ou non `Birth`, et par assertion au statut non `Documented`.

### IE-10 — Des événements disparaissent de l'export sans avertissement
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/gedcom_export.rs:461-473`
```rust
for event in &bundle.events {
    let Placement::Family(tag) = placement(&event.kind) else {
        continue;
    };
    let matches_family = !event.participants.is_empty()
        && event.participants.iter().all(|p| family.spouses.contains(&p.person_id))
        && event.participants.len() == family.spouses.len();
    if !matches_family {
        continue;
    }
```
- Problème : un `Marriage`/`Divorce` dont les deux participants ne forment pas
  une relation conjugale existante ne correspond à aucune `FAM` et disparaît
  sans un mot ; de même, un événement individuel n'est collecté que si un
  participant a le rôle `Subject` (`:354-359`), donc un événement saisi avec un
  seul participant `Parent` ou `Witness` est perdu. Les deux cas sont
  atteignables depuis l'application : rien n'oblige à créer la relation avant
  l'événement.
- Correctif : comptabiliser les événements non écrits et émettre un
  avertissement par événement, comme pour les relations non représentables
  (`:293-297`).

### IE-11 — `place_of` avale l'erreur de validation d'un lieu
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/gedcom.rs:459-461`
```rust
fn place_of(&self, node: usize) -> Option<Place> {
    first_child_value(self.nodes, node, "PLAC").and_then(|value| Place::new(value).ok())
}
```
- Problème : un `PLAC` invalide (vide après trim, ou > 500 octets) devient
  `None` sans avertissement, alors que tous les autres rejets du parseur passent
  par `ctx.warn`. L'utilisateur voit un import « réussi » avec des événements
  privés de leur lieu, compteur d'avertissements à zéro.
- Correctif : pousser un avertissement mentionnant la balise, le nœud et
  l'erreur du domaine.

### IE-12 — Un fichier JSON valide mais vide est un succès silencieux
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/json_import.rs:34-35`
```rust
#[serde(default)]
pub people: Vec<Person>,
```
- Problème : toutes les collections sont `#[serde(default)]`, il n'y a pas de
  `deny_unknown_fields` ni de contrôle d'un minimum d'entités (`prepare` accepte
  `total == 0`, `:97-109`). Une sauvegarde dont une clé a été renommée
  (`peoples`) se valide, le `WriteBatch` est vide, le commit réussit, et la CLI
  affiche « Import JSON : 0 personnes… » avec le code 0. `WriteBatch::is_empty()`
  existe mais n'est utilisé nulle part (ST-21).
- Correctif : rejeter un fichier sans aucune entité, et activer
  `deny_unknown_fields`.

### IE-13 — `--dry-run` JSON et import réel divergent sur les médias
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/service.rs:1363` contre `:1513-1515`
```rust
let mut warnings = self.validate_json_media_availability(&prepared).await?;
```
- Problème : `validate_json_media_availability` (`:1813-1835`) échoue si un
  objet média est absent du magasin, alors que `import_json` saute ces entrées
  quand `skip_existing` est vrai. Une sauvegarde v1 dont les objets ont été
  supprimés, restaurée dans une base contenant déjà les fiches, est donc
  **refusée par l'aperçu** alors que l'import réel aboutirait. L'aperçu web
  appelle précisément ce chemin (`workspace.rs:111-120`).
- Correctif : filtrer les entrées sautées avant ce contrôle, ou déplacer le
  contrôle dans la boucle partagée.

### IE-14 — `import gedcom --dry-run --skip-existing` ignore `--skip-existing`
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-cli/src/main.rs:1243-1254`
```rust
if dry_run {
    if json_output {
        print_json(&json!({
            "dry_run": true,
            "stats": parsed.stats,
```
- Problème : la branche n'utilise que `parsed.stats`, qui ne connaît pas la
  base, et retourne avant `import_gedcom(parsed, skip_existing)`. Un utilisateur
  qui simule un réimport voit « 9 personnes » alors que le vrai import n'en
  écrira aucune. Le chemin JSON, lui, soustrait explicitement les entités déjà
  présentes (`service.rs:1353-1355`).
- Correctif : un `gedcom_preview_with_skip` partagé.

### IE-15 — Citations de relations rattachées à une `FAM` par une heuristique de comptage
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/gedcom_export.rs:494-497`
```rust
if participants.len() == family.spouses.len()
    && participants.iter().all(|id| {
        family.spouses.contains(id) || family.children.iter().any(|(c, _)| c == id)
    })
```
- Problème : la condition compare un nombre de participants (conjoints + parents
  + enfants) au nombre de conjoints de la famille. Une filiation (1 parent +
  1 enfant) est donc prise pour un couple dès que la famille compte 2 conjoints,
  et sa citation est écrite au niveau `1 SOUR` de la `FAM`. Inversement, dans
  une famille à un seul conjoint, `2 != 1` : la citation est purement perdue,
  sans `else` ni avertissement.
- Correctif : résoudre explicitement la relation portée par la famille, et
  avertir quand aucune ne peut la porter.

### IE-16 — `MAX_WARNINGS` tronque sans rapporter le total, contrairement au commentaire
- Gravité : faible · Catégorie : lisibilité · Statut : [r]
- Preuve : `crates/genea-application/src/gedcom.rs:32-33,285-288`
```rust
/// Maximum number of warnings retained. The total is still reported.
const MAX_WARNINGS: usize = 500;
```
```rust
fn push_warning(warnings: &mut Vec<String>, warning: String) {
    if warnings.len() < MAX_WARNINGS {
        warnings.push(warning);
```
- Problème : aucun compteur de dépassements n'existe ; `stats.warnings` et
  `ImportReport.warnings` valent `warnings.len()`. Sur un fichier générant
  50 000 lignes invalides, la CLI annonce « 500 avertissements » : l'utilisateur
  n'a aucun moyen de savoir que 99 % des rejets sont tus.
- Correctif : un compteur `total` distinct du `Vec` tronqué.

### IE-17 — `FAMC`/`FAMS` ignorés sans avertissement, contrairement au contrat du module
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/gedcom.rs:11-13` ; `FAMC`/`FAMS`
  n'apparaissent nulle part dans le code de production
```rust
//! Everything else is reported as a warning, never silently dropped. This is
//! deliberately not a complete GEDCOM implementation: `OBJE` media, `SUBM`,
```
- Problème : un pointeur `1 FAMC @F7@` vers une `FAM` absente ne produit ni
  avertissement ni relation, alors que les autres pointeurs pendants
  (`HUSB`/`WIFE`/`CHIL`) avertissent bien (`:831-845`). Des filiations
  disparaissent sans trace.
- Correctif : avertir sur chaque `FAMC`/`FAMS` rencontré, ou les utiliser pour
  recouper les liens dérivés des `FAM`.

### IE-18 — Année à deux chiffres acceptée comme année 99 dans le parseur GEDCOM
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/gedcom.rs:400-407`
```rust
if number >= 1000 {
    ...
} else if year.is_none() {
    year = Some(number);
```
- Problème : `2 DATE 12 JAN 99` (fréquent dans des exports anciens) donne
  silencieusement l'an 99, accepté par `CalendarDate::new`, et l'événement se
  place en tête de chronologie. Variante GEDCOM de DO-5.
- Correctif : traiter les valeurs < 100 comme ambiguës (avertissement), ou
  exiger quatre chiffres.

### IE-19 — `unreachable!` dans une fonction publique d'export
- Gravité : faible · Catégorie : lisibilité · Statut : [r]
- Preuve : `crates/genea-application/src/gedcom_export.rs:423-425`
```rust
Placement::Family(_) => {
    unreachable!("person_events never collects family events")
}
```
- Problème : l'invariant dépend de la cohérence entre deux appels à
  `placement()` (`:343` et `:417`) ; toute évolution de la collecte transforme
  `export` en panique à l'exécution, dans un projet qui interdit `unsafe` et
  vise une gestion d'erreur sans panique.
- Correctif : avertissement + `continue`, ou calculer le placement une seule
  fois.

### IE-20 — L'export est quadratique en personnes × familles
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-application/src/gedcom_export.rs:428-434` puis `:439`
```rust
for family in &families {
    if family.spouses.contains(&person.id) {
        lines.push(format!("1 FAMS @{}@", family.xref));
```
- Problème : pour chaque personne on parcourt toutes les familles, et pour
  chaque famille tous les événements et toutes les relations : O(P·F) + O(F·E),
  alors que la construction des familles est linéaire. Sur 50 000 personnes et
  25 000 familles, l'export devient inutilisable.
- Correctif : index `PersonId → Vec<&Family>` et index des événements par paire
  de conjoints avant les boucles d'écriture.

## Points forts du round-trip

Le test e2e `gedcom_roundtrip.rs` vérifie réellement un aller-retour (noms,
dates, lieux, filiations, unions, sources) sur les données de démonstration — ce
qui donne de la valeur à la suite. Mais il ne contient **aucun `@`, aucune note
multi-lignes, aucun `CONC`**, et il entérine les pertes silencieuses (IE-9). Un
seul test complémentaire — round-trip avec `@` dans un nom, une note et un titre
— couvrirait IE-1, IE-2 et une partie d'IE-4.

## Couverture de tests de l'import/export

- **Échappement/déséchappement `@`** : aucun test ne contient `@@` ni `@`
  littéral (IE-1, IE-2).
- **Notes multi-lignes** : l'export vérifie la présence de `2 CONT`
  (`gedcom_export.rs:723`) sans réimporter ; la démo n'a que des notes d'une
  ligne (IE-4).
- **`CONC` et continuation par indentation** : seul
  `continuation_lines_merge_into_values` existe, et il vérifie la fusion en un
  espace — il fige le défaut.
- **xrefs dupliqués, vides ou hostiles** : aucun test (IE-6, DO-3).
- **Identifiants instables** : `gedcom_import_commits_and_is_idempotent_with_skip_existing`
  (`tests/application.rs:280-341`) ne réimporte que le fichier **identique** ;
  aucun test n'ajoute une ligne entre deux imports (IE-3).
- **`--dry-run`/`--skip-existing`** : la branche `dry_run` de la CLI n'a aucune
  assertion (IE-14).
- **Import JSON dégradé** : aucun test pour un fichier sans entités, sans clé
  `people`, sans `schema_version`, ou avec un champ inconnu (IE-12).
- **Volume** : le test s'arrête juste au-delà de `MAX_GEDCOM_LINES`, sans
  approcher `MAX_GEDCOM_NODES` : la complexité quadratique (IE-7, IE-20) est
  hors de toute surveillance.
