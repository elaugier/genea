# Protocole d'extension

## Principe

Une extension est un **processus séparé** qui expose des outils en lecture
seule au moyen de JSON-RPC 2.0 délimité par des nouvelles lignes sur son entrée
et sa sortie standard. Le processus hôte ne charge aucun code dans son propre
espace d'adressage.

Deux garanties structurent le modèle de sécurité :

1. **Charger un manifeste n'exécute rien.** Un manifeste est une donnée TOML.
2. **Aucun processus n'est lancé sans décision de confiance explicite.**
   `TrustDecision::Approved` est requis à chaque lancement ; la CLI exige
   `--approve`.

Le protocole ne constitue pas un bac à sable système : une extension approuvée
s'exécute avec les privilèges de l'utilisateur. Les permissions décrites
ci-dessous limitent les **données que l'hôte transmet**, pas les capacités du
système d'exploitation. Voir [`security.md`](security.md).

## Manifeste

Fichier `genea-extension.toml` :

```toml
[extension]
id = "lifespan"
name = "Durée de vie (exemple)"
version = "0.1.0"
protocol_version = 1
description = "Calcule une durée de vie à partir des événements de naissance et de décès."
entrypoint = "genea-extension-lifespan"
permissions = ["person:read", "event:read"]
```

Champs obligatoires : `id`, `name`, `version`, `protocol_version`,
`entrypoint`. `description` et `permissions` sont facultatifs.

### Validation

- `id` : 1 à 64 caractères, lettres ASCII, chiffres, `-`, `_`, `.`
  uniquement.
- `name` et `version` : non vides après suppression des espaces.
- `protocol_version` : doit valoir `1`. Une version future est refusée, pas
  interprétée approximativement.
- `entrypoint` : non vide, sans caractère de contrôle, **pas de chemin
  absolu**, **pas de composant `..`**. Le chemin est toujours résolu depuis le
  répertoire du manifeste, jamais via `PATH` : un manifeste ne peut pas faire
  exécuter un programme installé ailleurs. Le suffixe d'exécutable de la
  plateforme (`.exe` sous Windows) est essayé automatiquement. En
  développement, `--entrypoint` désigne explicitement un autre binaire.
- Environnement : le processus démarre avec un environnement vidé, réduit à
  une courte liste (`PATH`, répertoires temporaires, dossier personnel,
  locale, variables système Windows). Les secrets de l'hôte, dont les clés
  d'API des fournisseurs, ne sont jamais hérités.
- `permissions` : chaque valeur doit être connue ; les doublons sont éliminés.

### Permissions

| Permission | Données autorisées |
| --- | --- |
| `person:read` | identité, nom d'affichage, sexe, notes |
| `event:read` | événements et participants |
| `relationship:read` | relations et participants (réservé) |
| `source:read` | sources documentaires (réservé) |
| `media:read` | métadonnées de médias (réservé) |

`ExtensionHost::call_person_tool` exige simultanément `person:read` et
`event:read` avant de construire le contexte. Si une permission manque, l'appel
échoue avec `PermissionDenied` et **aucune donnée n'est envoyée**.

Les permissions `relationship:read`, `source:read` et `media:read` sont
reconnues et validées, mais aucun helper de l'hôte ne transmet encore ces
données dans le MVP.

### Décision de confiance

```rust
let manifest = ExtensionManifest::load("chemin/genea-extension.toml")?;
let mut host = ExtensionHost::launch(manifest, TrustDecision::Approved)?;
```

`TrustDecision::Denied` (ou toute autre valeur) produit `Untrusted` avant tout
`spawn`. Un manifeste chargé seul ne crée aucun processus et ne vérifie même
pas que le point d'entrée existe ; `resolve_entrypoint()` est une opération
distincte.

**La CLI persiste l'approbation.** `genea ext call --approve` enregistre les
empreintes SHA-256 du manifeste et de l'exécutable dans
`<données utilisateur>/extension-approvals.json`. Les appels suivants, sans
`--approve`, ne sont autorisés que si les deux empreintes sont inchangées :
un binaire ou un manifeste modifié est refusé et doit être revérifié puis
réapprouvé. `genea ext revoke --id <extension>` retire l'approbation. Une
extension sans aucune approbation enregistrée est refusée avant même que son
exécutable soit recherché.

En développement et dans les tests, `launch_with_entrypoint` accepte un chemin
explicite. Ce chemin peut être absolu ; il reste soumis à l'approbation
explicite. Le `--entrypoint` de la CLI est d'ailleurs refusé dans les builds
de production : il ne doit pas servir à contourner la validation d'un
manifeste.

## Transport

- Une requête JSON par ligne, terminée par `\n`.
- Une réponse JSON par ligne, terminée par `\n`.
- Encodage UTF-8.
- Les lignes vides sont ignorées.
- Les notifications et les réponses dont l'`id` ne correspond pas à la requête
  en cours sont ignorées ; l'hôte attend la réponse portant l'`id` attendu.
- La sortie d'erreur de l'extension est lue et journalisée en `debug`, jamais
  interprétée comme du protocole.
- Le processus enfant est lancé avec `kill_on_drop(true)` et tué à la
  destruction de l'hôte.
- Chaque requête a un délai d'attente de 10 secondes par défaut
  (`ExtensionHost::with_timeout` permet de le modifier, avec un minimum de
  100 ms).

## Cycle de vie

```text
hôte                                   extension
 |  initialize {protocol_version, host}   |
 |--------------------------------------->|
 |<---------------------------------------|  {protocol_version, extension}
 |  tools/list {}                         |
 |--------------------------------------->|
 |<---------------------------------------|  {tools: [...]}
 |  tools/call {name, arguments}          |
 |--------------------------------------->|
 |<---------------------------------------|  {content, structured, is_error}
 |  shutdown {}                           |
 |--------------------------------------->|
 |<---------------------------------------|  {}
```

Règles :

- `initialize` doit précéder `tools/list` et `tools/call`.
- L'hôte vérifie que la version renvoyée vaut `1` et que l'`id` de l'extension
  correspond à celui du manifeste. Une incohérence arrête le dialogue.
- `shutdown` est tenté si l'initialisation a réussi ; l'hôte attend ensuite
  deux secondes avant de tuer le processus.

## Méthodes

### `initialize`

Requête :

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol_version":1,"host":{"name":"genea","version":"0.1.0"}}}
```

Réponse :

```json
{"jsonrpc":"2.0","id":1,"result":{"protocol_version":1,"extension":{"id":"lifespan","name":"Durée de vie (exemple)","version":"0.1.0"}}}
```

### `tools/list`

Requête : `params` vide (`{}`).

Réponse :

```json
{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"lifespan.compute","description":"Calcule une durée de vie. Lecture seule.","input_schema":{"type":"object"}}]}}
```

`input_schema` est un JSON Schema décrivant l'objet `arguments`. Il est
informatif pour l'hôte du MVP ; l'extension doit valider ses propres entrées.

### `tools/call`

Requête :

```json
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"lifespan.compute","arguments":{"person":{"id":"01J...","name":"Marcel Verdier"},"events":[]}}}
```

Réponse de succès :

```json
{"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"Marcel Verdier : 75 ans (1932-04-12 – 2008-01-16)."}],"structured":{"person_id":"01J...","status":"ok","age_years":75,"age_days":27672},"is_error":false}}
```

Réponse d'échec applicatif (JSON-RPC valide) :

```json
{"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"Naissance manquante."}],"structured":{"status":"insufficient_data","missing":["naissance"]},"is_error":false}}
```

Un échec de l'outil peut être signalé de deux manières :

- `result.is_error = true` avec un contenu explicatif, pour une erreur
  fonctionnelle attendue ;
- une réponse `error` JSON-RPC (`code`, `message`), pour une requête invalide
  ou une méthode inconnue.

### `shutdown`

Requête : `params` vide. Réponse : `{}`. L'extension doit terminer sa boucle
après avoir répondu. L'hôte ne dépend pas de cette réponse pour tuer le
processus si celui-ci ne se termine pas.

## Codes d'erreur JSON-RPC

| Code | Constante | Usage |
| --- | --- | --- |
| `-32700` | `PARSE_ERROR` | ligne non JSON |
| `-32600` | `INVALID_REQUEST` | requête mal formée |
| `-32601` | `METHOD_NOT_FOUND` | méthode ou outil inconnu |
| `-32602` | `INVALID_PARAMS` | paramètres invalides |
| `-32603` | `INTERNAL_ERROR` | erreur interne |

Ces codes sont exportés par `genea_extensions::protocol`.

## Contexte personne transmis par l'hôte

Lorsque la CLI appelle `ext call --person <nom|id>`, l'hôte résout la personne,
lit sa fiche applicative et construit :

```json
{
  "person": {
    "id": "01J...",
    "name": "Marcel Verdier",
    "sex": "male",
    "notes": null
  },
  "events": [
    {
      "id": "01J...",
      "kind": "birth",
      "date": {"from": {"year": 1901, "month": 4, "day": 12}, "qualifier": "exact"},
      "place": "Saint-Fictif",
      "description": null,
      "participants": [{"person_id": "01J...", "role": "subject"}]
    }
  ]
}
```

Seuls les champs ci-dessus sont exposés. Aucun chemin de fichier, aucune
adresse, aucun secret et aucune autre personne ne sont inclus.

## Exemple exécutable

Le dépôt fournit `extensions/examples/lifespan`, qui calcule une durée de vie à
partir des événements `birth` et `death`. Il n'accède ni au réseau ni au
système de fichiers et n'a aucun état caché.

```powershell
cargo build -p genea-extension-lifespan

cargo run -p genea-cli -- ext list \
  --manifest extensions/examples/lifespan/genea-extension.toml

cargo run -p genea-cli -- ext call \
  --manifest extensions/examples/lifespan/genea-extension.toml \
  --tool lifespan.compute --person "Marcel Verdier" --approve \
  --entrypoint target/debug/genea-extension-lifespan
```

`--entrypoint` est nécessaire ici parce que le binaire compilé n'est pas dans
le répertoire du manifeste, seul endroit où le point d'entrée est cherché. Sans
`--approve`, la commande refuse de démarrer l'extension. Sans `--person`,
`--input '<json>'` transmet un objet JSON arbitraire.

Sortie structurée typique :

```json
{
  "content": [{"type": "text", "text": "Marcel Verdier : 75 ans (1932-04-12 – 2008-01-16)."}],
  "structured": {
    "person_id": "01J...",
    "name": "Marcel Verdier",
    "status": "ok",
    "birth": "1932-04-12",
    "death": "2008-01-16",
    "age_years": 75,
    "age_days": 27672,
    "precision": "exact",
    "approximate": false
  },
  "is_error": false
}
```

L'extension gère aussi `status: "insufficient_data"` lorsque la naissance ou le
décès manque, et signale `approximate: true` si une date porte un qualificatif
autre que `exact`.

## Écrire une extension

1. Lire des lignes JSON sur `stdin`, écrire une ligne JSON sur `stdout` par
   requête. Ne rien écrire d'autre sur `stdout` : les journaux vont sur
   `stderr`.
2. Répondre à `initialize` avec la version `1` et l'identifiant du manifeste.
3. Refuser les méthodes inconnues avec `-32601`.
4. Valider `arguments` ; ne jamais supposer qu'un champ est présent.
5. Rester en lecture seule : le protocole du MVP n'expose aucune méthode
   d'écriture.
6. Terminer proprement sur `shutdown` ou EOF.
7. Déclarer uniquement les permissions réellement utilisées.

## Limites du MVP

- Pas de registre d'extensions distant, pas de signature de manifeste et pas de
  mise à jour automatique.
- Pas de bac à sable OS : l'approbation est la frontière de sécurité réelle.
- Pas de streaming de résultats d'outil ni d'appels inverses de l'extension
  vers l'hôte.
- Les permissions `relationship:read`, `source:read` et `media:read` sont
  déclaratives ; aucun helper ne transmet encore ces données.
- Une seule requête en vol à la fois ; les notifications de l'extension sont
  ignorées.
