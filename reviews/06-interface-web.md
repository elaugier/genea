# 06 — Interface web (`genea-web`)

Périmètre lu : `src/lib.rs` (1 234 lignes), `src/workspace.rs`,
`static/index.html`, `static/app.js` (2 210 lignes), `static/app.css`,
`tests/http.rs` (1 317 lignes), plus les ADR 0006/0007/0008 et
`docs/security.md`.

## Ce qui est solide

- **Aucune injection DOM dans le client** : `grep` sur
  `innerHTML|insertAdjacentHTML|outerHTML` dans `app.js` ne renvoie rien. Tout
  le rendu passe par `textContent`/`createTextNode` (`app.js:26-49`) ; les seuls
  `href` construits sont `/api/media/{id}` percent-encodé et des URL blob
  (`app.js:1038-1049`).
- **Jeton d'écriture correctement traité** : comparaison en temps constant et
  refus du jeton vide (`lib.rs:845-853`), en-tête personnalisé donc non
  forgeable par un formulaire inter-site, contrôle **avant** la lecture du corps
  (`lib.rs:862-876`), aucun jeton dans les journaux, `Referrer-Policy:
  no-referrer` (`:277-280`).
- **Ordre des gardes correct** : `local_guard` (Host/Origin) appliqué en
  dernier donc exécuté en premier, avant le jeton (`:163`) ; refus d'une adresse
  non loopback **avant** `TcpListener::bind` (`:186-189`).
- **Chemin des médias non détournable** : la clé de stockage ne vient jamais de
  l'URL, `object_path` n'accepte qu'un hash hexadécimal minuscule en deux
  segments, et `Content-Disposition` assainit `"` `\` CR LF (`:550`).
- **Validation par signature à l'upload** : type binaire obligatoire et égal au
  type déclaré (`:693-707`, `:797-804`), taille plafonnée par route, corps JSON
  plafonné à 256 Kio (`:138`), opérations de fichiers sérialisées par
  `try_lock` (`workspace.rs:78,131,148`).
- **Circuit de propositions respecté pour les mutations de registre** :
  `POST /api/proposals` n'écrit qu'une proposition `pending` attribuée à
  `web:browser`, l'acceptation passe par `Application::accept_proposal` avec
  `Actor::user()`, et une seconde décision renvoie 409 (`:1096-1107`,
  `:1187-1197`, test `tests/http.rs:466-476`).

## Constats

### WE-1 — La forme « relâchée » des mises à jour efface silencieusement des données
- Gravité : élevé · Catégorie : correction · Statut : [v]
- Preuve : `crates/genea-web/src/lib.rs:993-1004` puis la conversion
  `:1046-1063`, et l'application `crates/genea-application/src/service.rs:1979-1983`
```rust
struct WebEvent {
    kind: EventKind,
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    place: Option<String>,
    #[serde(default)]
    participants: Vec<EventParticipant>,
    #[serde(default)]
    description: Option<String>,
}
```
```rust
event.kind = command.changes.kind;
event.date = command.changes.date;
event.place = command.changes.place;
event.participants = command.changes.participants;
event.description = command.changes.description;
```
- Problème : `WebEvent`/`WebRelationship` rendent facultatifs des champs que la
  commande stricte exige, et `update_event` **remplace** ces champs. Un client
  qui envoie `{"type":"update_event","command":{"id":…,"expected_revision":…,
  "changes":{"kind":"birth","date":"1900"}}}` crée une proposition `pending`
  valide ; à l'acceptation, `place`, `description` et **tous les participants**
  de l'événement existant sont effacés — alors que le détail du payload affiché
  à l'approbateur est replié par défaut (`app.js:1479-1485`). Même mécanisme
  pour `notes`/`start_date`/`end_date` d'une relation. C'est une perte de
  données déclenchée par une omission, et validée par un clic.
- Correctif : supprimer les `#[serde(default)]` sur `place`, `description`,
  `participants`, `notes` : l'omission doit être un 400, pas une suppression.

### WE-2 — `/api/media/{id}` sert n'importe quel type MIME `inline`, depuis l'origine de l'application
- Gravité : élevé · Catégorie : sécurité · Statut : [v]
- Preuve : `crates/genea-web/src/lib.rs:540-553`
```rust
let content_type = HeaderValue::from_str(&media.mime_type)
    .map_err(|error| ApiError::bad_request(error.to_string()))?;
...
    "inline; filename=\"{}\"",
    media.file_name.replace(['"', '\\', '\r', '\n'], "_")
```
- Problème : le type servi vient de la base, sans liste blanche — il n'y a de
  liste blanche que sur le chemin du téléversement (`:693-707`). Or
  `Media::validate` n'exige qu'un `type/sous-type`, et le chemin d'acceptation
  d'une proposition de média ne compare jamais le type aux octets (AP-6). Une
  proposition `StagedMedia { mime_type: "text/html" }` sur un objet déjà présent
  dans le magasin produit donc du HTML rendu **en document** sur
  `127.0.0.1:7777`, c'est-à-dire sur l'origine de confiance : contenu arbitraire
  affiché dans l'UI, hameçonnage visuel. La CSP freine l'exécution de script
  inline, elle n'empêche pas le rendu du document.
- Correctif : liste blanche de types pour l'affichage `inline`
  (jpeg/png/gif/webp/pdf), `Content-Disposition: attachment` pour tout le reste,
  et refus à l'import des types hors liste.

### WE-3 — Les routes de fichiers appliquent des mutations directes, hors circuit de propositions
- Gravité : moyen · Catégorie : architecture · Statut : [v]
- Preuve : `crates/genea-web/src/workspace.rs:104-107` et `:128-131`, contre
  `docs/adr/0007-web-proposals-write-token.md:25`
```rust
(FileKind::Gedcom, Operation::Apply) => {
    let parsed = app.gedcom_preview(text, "import depuis le navigateur")?;
    let report = app.import_gedcom(parsed, false).await?;
```
- Problème : `POST /api/files/gedcom/apply` et `/api/files/backup/apply`
  écrivent plusieurs milliers de lignes sans proposition, sans décision
  traçable et sans possibilité de rejet ; l'audit ne porte qu'un acteur
  technique (`import:gedcom`). La seule barrière est le jeton d'écriture et un
  bouton « Confirmer l'import » dans la même page (`app.js:271-277`), y compris
  en espace compagnon où `/api/proposals/{id}/accept` n'est pas monté
  (`lib.rs:130-136`). Un import GEDCOM altère irréversiblement l'arbre.
- Correctif : soit matérialiser l'import comme une proposition dédiée (aperçu
  figé + décision), soit inscrire explicitement l'exception dans l'ADR 0007 avec
  la trace d'approbation humaine correspondante — et documenter la route dans
  la liste des routes d'écriture de `docs/architecture.md`.

### WE-4 — Le tour de chat tourne dans une tâche détachée sans annulation ni contre-pression
- Gravité : moyen · Catégorie : correction · Statut : [v]
- Preuve : `crates/genea-web/src/lib.rs:657-672`
```rust
let (sender, receiver) = tokio::sync::mpsc::unbounded_channel::<ChatEvent>();
let message = request.message;
let conversation_id = request.conversation_id;
tokio::spawn(async move {
```
- Problème : le `spawn` n'est lié ni à la réponse SSE ni à une annulation. Si
  l'onglet se ferme ou que le flux est abandonné, `chat_streaming` continue
  jusqu'au bout (jusqu'à 6 tours d'outils), écrit l'historique et consomme des
  appels fournisseur pour une réponse que personne ne lira. Le canal `unbounded`
  supprime toute contre-pression face à un client lent, et un `panic` dans la
  tâche ferme le canal : le flux se termine **proprement, sans événement
  `error`**, laissant une bulle assistant vide.
- Correctif : canal borné, jeton d'annulation lié à la durée de vie de la
  réponse, et événement `error` explicite si le canal se ferme sans terminal.

### WE-5 — Les octets d'un média sont écrits avant l'existence de la proposition, et rien ne les nettoie
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-web/src/lib.rs:806-833`
```rust
let stored = web
    .application
    .media_store()
    .put(genea_storage_api::PutMedia {
```
- Problème : si `application.propose(...)` échoue (base verrouillée, disque
  plein), le blob reste orphelin et l'erreur est renvoyée comme s'il n'y avait
  rien eu ; une proposition rejetée laisse aussi son blob. Avec 32 Mio par
  requête et 120 requêtes/minute, un client détenant le jeton peut écrire
  plusieurs gigaoctets dans `data/media` sans qu'aucune ligne de base ne les
  référence. `docs/security.md` reconnaît l'absence de nettoyage, ce qui ne
  borne pas le remplissage (voir aussi ST-10 : aucun GC possible).
- Correctif : créer la proposition d'abord, stocker ensuite, supprimer le blob
  sur le chemin d'erreur, et prévoir un GC des clés non référencées.

### WE-6 — L'adresse d'écoute accepte tout loopback, mais le garde `Host` n'en autorise qu'une partie
- Gravité : moyen · Catégorie : correction · Statut : [v]
- Preuve : `crates/genea-web/src/lib.rs:186-189` contre `:228-231`
```rust
if !address.ip().is_loopback() {
    return Err(WebError::NonLoopback(address));
}
```
```rust
matches!(
    host.to_ascii_lowercase().as_str(),
    "localhost" | "127.0.0.1" | "[::1]"
)
```
- Problème : `IpAddr::is_loopback` couvre tout `127.0.0.0/8`, mais le garde ne
  reconnaît que `127.0.0.1`. Avec `web.address = "127.0.0.2:7777"`, la CLI
  accepte, le serveur se lie correctement, puis **toutes** les requêtes du
  navigateur (`Host: 127.0.0.2:7777`) reçoivent 403 « hôte non local refusé »,
  y compris `/`. Le serveur démarre et est inutilisable, avec un message qui
  accuse le client.
- Correctif : comparer à l'autorité réelle de `local_addr`, ou refuser au
  démarrage toute adresse loopback hors de la liste reconnue.

### WE-7 — `offset` est renvoyé au client mais jamais appliqué
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-web/src/lib.rs:344-346` et `:463-464`
```rust
let mut page = application.search_people(text, request.limit).await?;
page.offset = request.offset;
page
```
- Problème : `search_people` et `list_conversations` appellent
  `PageRequest::first(limit)` (offset forcé à 0, `service.rs:358-362`,
  `:2396-2401`) ; la couche web réécrit ensuite `page.offset`. `GET
  /api/people?q=mar&offset=200` renvoie donc les 100 **premiers** résultats en
  annonçant `"offset": 200` : toute pagination cliente boucle ou saute des
  fiches, silencieusement.
- Correctif : transmettre le `PageRequest` complet et supprimer la réécriture.

### WE-8 — Le limiteur de débit est un seau unique, alimenté par les requêtes refusées
- Gravité : moyen · Catégorie : sécurité · Statut : [v]
- Preuve : `crates/genea-web/src/lib.rs:879-893`
```rust
let (key, limit) = if path == "/api/chat" {
    ("chat", CHAT_RATE_LIMIT)
} else {
    ("writes", WRITE_RATE_LIMIT)
};
```
- Problème : la clé ne dépend ni du client ni de la route — `"writes"` couvre
  aussi bien une proposition qu'un import de 128 Mio — et le compteur est
  incrémenté **avant** la validation du jeton (`:867-870`). Un processus local,
  ou un onglet bloqué en boucle, qui envoie 120 requêtes sans jeton suffit à
  faire répondre 429 à l'utilisateur légitime pendant 60 s sur toutes les
  écritures.
- Correctif : clé par route (et par jeton valide), quotas distincts pour les
  routes coûteuses.

### WE-9 — Un en-tête `Origin` illisible désactive le contrôle d'origine
- Gravité : moyen · Catégorie : sécurité · Statut : [v]
- Preuve : `crates/genea-web/src/lib.rs:247-250`
```rust
if let Some(origin) = headers
    .get(header::ORIGIN)
    .and_then(|value| value.to_str().ok())
{
```
- Problème : `Host` échoue **fermé** (absence ou octets non ASCII ⇒ 403,
  `:236-246`), `Origin` échoue **ouvert** : si la valeur n'est pas convertible
  en `str`, le `if let` ne matche pas et le contrôle est entièrement sauté.
  Inexploitable par un navigateur aujourd'hui, mais c'est la dissymétrie de
  conception qui transforme toute anomalie d'en-tête en contournement,
  contrairement à `docs/security.md:82-84`.
- Correctif : rejeter (403) tout `Origin` présent mais non convertible, et
  comparer le schéma sans tenir compte de la casse (`HTTP://` est aujourd'hui
  refusé alors qu'il est légitime).

### WE-10 — L'analyse d'autorité accepte des valeurs qu'elle ne comprend pas
- Gravité : faible · Catégorie : sécurité · Statut : [v]
- Preuve : `crates/genea-web/src/lib.rs:211-219`
```rust
if !tail.is_empty() && !tail.starts_with(':') {
    return false;
}
format!("[{host}]")
```
- Problème : la branche IPv4 exige un port numérique (`:220-224`), la branche
  IPv6 non : `[::1]:7777@evil.com`, `[::1]:abc` et `[::1]:` sont acceptés comme
  autorités loopback. Aucun contournement exploitable trouvé (l'hôte reste
  exactement `::1`), mais le parseur accepte désormais des `Host` qu'aucun
  navigateur n'émet, et les tests ne couvrent que `[::1]` et `[::1]:7777`.
- Correctif : n'accepter que `]` ou `]:<chiffres>`, et ajouter ces cas aux
  tests.

### WE-11 — Les erreurs de chat renvoient HTTP 200
- Gravité : faible · Catégorie : correction · Statut : [v]
- Preuve : `crates/genea-web/src/lib.rs:667-671`
```rust
let terminal = match outcome {
    Ok(outcome) => ChatEvent::Done(outcome),
    Err(error) => ChatEvent::Error(error.to_string()),
};
```
- Problème : la validation du corps a lieu avant le flux (`:653-655`), mais tout
  échec pendant le tour devient un événement `error` dans une réponse 200. Un
  `conversation_id` inconnu ou un fournisseur en panne répond 200 : journaux,
  tests et clients non-JS ne peuvent pas distinguer succès et échec.
- Correctif : valider `conversation_id` et la disponibilité du fournisseur avant
  d'ouvrir le flux.

### WE-12 — Les 403 du garde local n'ont aucun en-tête de sécurité
- Gravité : faible · Catégorie : sécurité · Statut : [v]
- Preuve : `crates/genea-web/src/lib.rs:285-287` et les retours anticipés
  `:241,245,258`, contre l'insertion des en-têtes après `next.run()` (`:263-281`)
```rust
fn forbidden(message: &str) -> Response {
    (StatusCode::FORBIDDEN, Json(json!({ "error": message }))).into_response()
}
```
- Problème : CSP, `nosniff`, `X-Frame-Options` et `no-store` sont insérés sur le
  chemin nominal uniquement ; les réponses de refus — le chemin le plus exposé —
  en sont privées, alors que `docs/security.md:86` annonce « toutes les
  réponses ». Aucun test ne vérifie les en-têtes sur une erreur (seul `/` est
  testé, `tests/http.rs:184-198`).
- Correctif : en-têtes appliqués dans un `map_response` extérieur, et un test sur
  une réponse 403.

### WE-13 — L'erreur de forme réelle est avalée, l'erreur trompeuse est renvoyée
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-web/src/lib.rs:1066-1076`
```rust
Err(_) => Err(ApiError::bad_request(format!(
    "mutation invalide : {strict_error}"
```
- Problème : quand le formulaire web est fautif, l'utilisateur reçoit l'erreur
  de la forme **stricte** (`expected struct NewEvent`, noms de types internes)
  alors que l'erreur de `WebMutation` décrivait le vrai problème ; celle-ci est
  jetée par `Err(_)`. Le message interne fuit en plus la structure des types du
  serveur dans une réponse HTTP.
- Correctif : renvoyer l'erreur de `WebMutation`, journaliser le détail serde.

### WE-14 — `create_media` n'a pas de libellé : les propositions de média affichent le code brut
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-web/static/app.js:1432-1453` (aucune entrée
  `create_media`)
- Problème : le seul chemin de création de média passe par
  `ProposedMutation::CreateMedia`, donc la carte à approuver affiche « Mutation :
  create_media » au lieu d'un libellé français.
- Correctif : ajouter le libellé et un test de complétude.

### WE-15 — `eventLabel` et `relationshipLabel` sont deux copies identiques
- Gravité : faible · Catégorie : lisibilité · Statut : [r]
- Preuve : `crates/genea-web/static/app.js:1082-1098`
```javascript
function eventLabel(kind) { ... }
```
- Problème : les deux fonctions ne diffèrent que par leur valeur de repli, et
  `Object.entries(kind)[0]` dépend de l'ordre des clés du JSON serveur.
- Correctif : un helper `kindLabel(kind, fallback)`.

### WE-16 — La fiche active est déterminée par `textContent.includes(id)`
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-web/static/app.js:479-481`
```javascript
card.classList.toggle("is-active", card.textContent.includes(id));
```
- Problème : le test porte sur le texte rendu, qui contient nom, dates et
  identifiant. Un nom ou une date contenant la chaîne d'un identifiant active la
  mauvaise carte.
- Correctif : comparer `card.dataset.id`.

### WE-17 — `resolvePersonInput` transforme un texte libre en identifiant
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-web/static/app.js:473-474`
```javascript
if (!/\s/.test(text)) return text;
```
- Problème : une faute de frappe sans espace part dans la proposition comme
  identifiant ; la proposition est créée puis échoue à l'acceptation, donc
  l'utilisateur voit une carte `pending` qui ne peut pas aboutir.
- Correctif : n'accepter qu'une valeur présente dans l'annuaire chargé, ou de
  forme validée.

### WE-18 — Le contrôle de taille côté client est neutralisé si `/api/workspace` a échoué
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-web/static/app.js:186-187,308-309`
```javascript
if (file.size > fileLimits[kind]) {
```
- Problème : `fileLimits` n'est rempli que par `loadWorkspace` ; en cas d'échec,
  la comparaison est toujours fausse et le message afficherait `NaN Mio`. Le
  fichier part quand même et l'utilisateur n'apprend le dépassement qu'après le
  transfert, par un 413 générique.
- Correctif : valeurs de repli constantes et refus explicite si la limite est
  inconnue.

### WE-19 — Reconnexion WebSocket sans temporisation croissante, même sur refus définitif
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-web/static/app.js:2173-2177`
```javascript
socket.addEventListener("close", () => {
  setLive("offline", "Hors ligne");
  state.socket = null;
  setTimeout(connectEvents, 3000);
```
- Problème : une poignée de main refusée par `local_guard` produit un cycle
  toutes les 3 s, indéfiniment, y compris onglet caché. Rien ne distingue un
  serveur arrêté d'un refus permanent, et l'utilisateur reste sur « Hors ligne »
  sans explication.
- Correctif : backoff exponentiel plafonné, arrêt après N échecs avec message.

### WE-20 — Les corps de requête sont entièrement matérialisés, avec copies
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-web/src/workspace.rs:83-93` et
  `crates/genea-web/src/lib.rs:772-778`
```rust
let bytes = to_bytes(request.into_body(), limit)
```
```rust
.bytes()
.await
.map_err(|error| ApiError::bad_request(error.to_string()))?
.to_vec(),
```
- Problème : un import de 128 Mio est lu intégralement puis re-vu en `&str`
  pendant que l'arbre JSON parsé coexiste ; côté média, `field.bytes()` renvoie
  déjà un `Bytes` que `.to_vec()` recopie, puis `put` recopie encore pour le
  SHA-256. Le pic mémoire dépasse largement la limite annoncée, sur un serveur
  async où ce travail n'est pas déporté en `spawn_blocking`.
- Correctif : supprimer les copies inutiles et déporter parsing GEDCOM/JSON dans
  `spawn_blocking` avec un budget mémoire explicite.

### WE-21 — Point à confirmer : interaction des deux `DefaultBodyLimit`
- Gravité : indéterminée · Catégorie : correction · Statut : non tranché
- Preuve : `crates/genea-web/src/lib.rs:124-140`
```rust
let mut writes = Router::new().route(
    "/api/media/propose",
    post(propose_media).route_layer(DefaultBodyLimit::max(MAX_MEDIA_BODY_BYTES)),
);
...
let writes = writes
    .layer(DefaultBodyLimit::max(MAX_WRITE_BODY_BYTES))
```
- Question : la route média demande 32 Mio, mais le routeur `writes` reçoit
  ensuite une limite de 256 Kio. Selon l'ordre d'insertion dans les extensions
  de requête, l'une écrase l'autre. `docs/security.md` et le message d'erreur
  `« le fichier média dépasse la limite de 32 Mio »` supposent que la limite
  média gagne. Aucun test ne l'établit : `oversized_write_bodies_are_rejected_before_parsing`
  ne couvre que `/api/proposals`, et le test d'upload n'envoie qu'un petit
  fichier (`tests/http.rs:973-1020`).
- Correctif : un test qui envoie 1 Mio sur `/api/media/propose` et attend 201
  (ou 413 si la limite réelle est 256 Kio) — puis aligner le code sur le
  comportement voulu.

## Couverture de tests du web

- **Aucun test de `/api/events`** : ni la poignée de main refusée par
  `local_guard`, ni la diffusion, ni le cas `Lagged` (`lib.rs:580-589`).
- **Aucun `Origin` accepté** : le seul `Origin` testé est
  `https://evil.example.com` (`tests/http.rs:176`) ; la branche positive
  `is_loopback_authority` (`:255`) n'est jamais validée de bout en bout.
- **Cas d'autorité** : 7 hôtes acceptés et 8 refusés, sans `[::1]:port:extra`,
  port non numérique, ni espace de fin (WE-10).
- **Expiration de la fenêtre de débit** : seul le dépassement est testé ; le
  caractère global du seau (WE-8) ne l'est pas.
- **Routes de lecture sans test de succès** : `/api/search`, `/api/sources`,
  `/api/health`, `/api/files/export-gedcom`.
- **Pagination** : aucun test d'`offset` (WE-7).
- **En-têtes de sécurité** : testés sur `/` seulement (WE-12).
- **Conflit de révision** : aucun test de `expected_revision` périmé, alors que
  c'est le garde-fou d'écrasement du modèle.
- **Limites de corps** : ni le plafond média, ni le 413 des routes fichiers
  (WE-21).
- **Client JS** : 2 210 lignes sans un seul test ; `streamChat` et son analyseur
  SSE, `resolvePersonInput` (WE-17) et `wireFileForm` (WE-18) ne sont vérifiés
  que manuellement.
