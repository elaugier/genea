# Fournisseurs de modèle

## Contrat

Tout fournisseur implémente `genea_ai_api::ModelProvider` :

```rust
#[async_trait]
pub trait ModelProvider: Send + Sync {
    fn id(&self) -> &str;
    fn capabilities(&self) -> &ModelCapabilities;

    async fn generate(&self, request: GenerateRequest) -> AiResult<GenerateResponse>;

    async fn stream(&self, request: GenerateRequest) -> AiResult<EventStream> {
        Err(AiError::Unsupported("...".to_owned()))
    }

    async fn health_check(&self) -> AiResult<()> {
        Ok(())
    }
}
```

`generate` est le seul appel obligatoire. Aucun consommateur ne doit supposer
qu'une capacité existe : `ModelCapabilities` décrit explicitement ce que le
fournisseur sait faire.

```rust
pub struct ModelCapabilities {
    pub provider_id: String,
    pub model: String,
    pub max_context_tokens: usize,
    pub max_output_tokens: Option<usize>,
    pub streaming: bool,
    pub tool_calling: bool,
    pub structured_output: bool,
    pub vision: bool,
    pub audio: bool,
}
```

Règles appliquées par l'orchestrateur et l'adaptateur :

- si le modèle ne déclare pas `tool_calling`, aucun outil ne lui est proposé ;
- si le modèle ne déclare pas `structured_output`, une requête avec
  `response_format` est refusée explicitement ;
- si le modèle ne déclare pas `vision`, une requête contenant une pièce jointe
  est refusée, jamais silencieusement amputée ;
- `audio` n'est utilisé par aucune interface du MVP, mais fait partie du contrat
  pour les implémentations futures.

## Fournisseur `fake`

`genea-ai-fake` est le fournisseur par défaut. Ce n'est **pas** un modèle de
langage : c'est un moteur de règles déterministe qui reconnaît quelques
formulations françaises et anglaises et émet les mêmes appels d'outils typés
qu'un vrai modèle.

| Capacité | Valeur |
| --- | --- |
| `provider_id` | `fake` |
| `model` | `deterministic-rule-based` |
| `streaming` | `true` |
| `tool_calling` | `true` |
| `structured_output` | `true` |
| `vision`, `audio` | `false` |
| Contexte annoncé | 8192 tokens |

Intentions reconnues (selon la formulation) : aide, recherche de personne,
arbre, chronologie, création de personne. Le fournisseur ne fait aucun accès
réseau, ne lit aucun fichier et ne conserve aucun état.

Il sert à trois choses :

1. exercer le pipeline complet sans GPU, sans modèle et sans réseau ;
2. rendre les tests reproductibles ;
3. fournir un point de comparaison lors du développement d'un adaptateur réel.

Utilisation :

```toml
[ai]
provider = "fake"
```

```powershell
cargo run -p genea-cli -- ai chat "cherche Aurélie"
```

Une création demandée en langage naturel produit une **proposition**, pas une
écriture. Voir [`architecture.md`](architecture.md) et l'ADR
[0004](adr/0004-human-approved-ai-writes.md).

## Adaptateur compatible OpenAI

`genea-ai-openai` parle le protocole HTTP `POST /chat/completions` et
`GET /models`. Il fonctionne avec :

- `llama-server` de llama.cpp, servant un GGUF local ;
- l'API de compatibilité `/v1` d'Ollama ;
- tout service compatible OpenAI, local ou distant.

Il ne contient **aucun moteur d'inférence GGUF**. Le chargement du modèle, la
gestion du GPU/NPU et la quantification restent la responsabilité du serveur.
Voir l'ADR [0003](adr/0003-openai-compatible-provider.md).

### Configuration

```toml
[ai]
provider = "openai"
base_url = "http://127.0.0.1:8080/v1"
model = "local-model"
api_key_env = "GENEA_API_KEY"   # facultatif en local
allow_remote_data = false
timeout_secs = 120
max_context_tokens = 4096
max_output_tokens = 1024
temperature = 0.2
tool_calling = true
structured_output = false
vision = false
streaming = true
```

- `base_url` doit commencer par `http://` ou `https://` et désigner la racine de
  l'API, sans slash final. L'adaptateur ajoute `/chat/completions`.
- `api_key_env` contient un **nom de variable d'environnement**, jamais la clé.
  Si la variable est déclarée mais absente, la CLI s'arrête avec une erreur.
  La clé est envoyée en `Authorization: Bearer`.
- `tool_calling`, `structured_output`, `vision` et `streaming` doivent refléter
  ce que le serveur configuré sait réellement faire. Les activer à tort produit
  des erreurs explicites côté adaptateur ou côté serveur, pas une dégradation
  silencieuse.
- `streaming` utilise les server-sent events (`stream: true` et
  `stream_options.include_usage`). Les deltas de texte sont relayés en
  `StreamEvent::TextDelta`, les appels d'outils fragmentés sont réassemblés,
  puis un événement `Completed` porte la réponse finale. L'orchestrateur
  consomme ce flux quand la capacité `streaming` est déclarée
  (`Orchestrator::chat_streaming` expose les deltas aux interfaces) et
  retombe sur `generate` sinon. Mettre `streaming = false` pour les points de
  terminaison qui refusent le paramètre `stream`.

### Profils fournis

Deux profils prêts à l'emploi sont versionnés dans `config/` :

- `config/ollama-local.toml` : Ollama sur `127.0.0.1` avec `gemma4:e4b` ;
- `config/mistral-cloud.toml` : API Mistral avec `ministral-8b-latest`.

Ils sont prévus pour être utilisés en place depuis la racine du projet :

```powershell
genea --config config/ollama-local.toml ai status
genea --config config/ollama-local.toml ai probe
genea --config config/mistral-cloud.toml ai status
genea --config config/mistral-cloud.toml ai probe
```

Leurs chemins de stockage pointent vers `../data` parce qu'ils résident dans
`config/`. Si vous copiez l'un de ces fichiers ailleurs, adaptez les chemins.
Le profil Mistral est un choix de commodité pour les machines dont le matériel
ne suffit pas à faire tourner un modèle local ; il n'est pas un choix de
confidentialité équivalent.

### `llama-server`

```powershell
llama-server -m modele.gguf --port 8080
$env:GENEA_API_KEY = "local"
cargo run -p genea-cli -- ai status
cargo run -p genea-cli -- ai chat "cherche Aurélie"
```

`llama-server` expose par défaut une API compatible sur
`http://127.0.0.1:8080/v1`. Le nom de modèle transmis (`local-model` ci-dessus)
doit être accepté par le serveur ; autrement, utilisez le nom qu'il annonce sur
`/v1/models`.

### Ollama

```powershell
ollama serve
ollama pull un-modele
```

```toml
[ai]
provider = "openai"
base_url = "http://127.0.0.1:11434/v1"
model = "un-modele"
```

Ollama n'exige pas de clé pour une instance locale ; laissez `api_key_env`
absent. Les capacités d'appel d'outils dépendent du modèle choisi.

Exemple avec `gemma4:e4b` sur la même machine :

```powershell
ollama pull gemma4:e4b
ollama serve
genea ai status
genea ai probe
genea ai chat "cherche Aurélie"
```

```toml
[ai]
provider = "openai"
base_url = "http://127.0.0.1:11434/v1"
model = "gemma4:e4b"
allow_remote_data = false
timeout_secs = 120
max_context_tokens = 8192
max_output_tokens = 1024
temperature = 0.2
tool_calling = true
structured_output = false
vision = false
streaming = true
```

Le modèle n'est pas copié ni embarqué dans `genea` : il reste chargé et exécuté
par Ollama. `genea` ne fait que lui parler par HTTP. `genea ai status` et
`genea doctor` vérifient `/v1/models` ; si le nom configuré n'y apparaît pas,
la connexion est signalée comme défaillante même lorsque le serveur répond.
Exécutez ensuite `genea ai probe` : la présence du modèle ne garantit pas qu'il
produise les appels d'outils structurés nécessaires à la recherche généalogique.
`phi4-mini` peut être essayé de la même façon, mais ne doit être retenu que si
la sonde passe avec votre version exacte d'Ollama ; dans nos tests, il écrivait
un pseudo-appel en texte au lieu du champ `tool_calls`.

Pour un serveur Ollama sur une autre machine du réseau local, par exemple
`http://192.168.10.191:11434/v1`, il faut explicitement mettre
`allow_remote_data = true`. Une adresse privée `192.168.x.x` n'est pas loopback :
les requêtes quittent la machine. En HTTP simple, elles sont lisibles par un
appareil capable d'observer ce réseau. Cette configuration peut être acceptable
sur un réseau domestique maîtrisé, mais elle n'est pas équivalente à une
exécution sur `127.0.0.1` ni à HTTPS.

### API Mistral

L'API Mistral est compatible avec l'adaptateur OpenAI. Le profil
`config/mistral-cloud.toml` utilise `ministral-8b-latest`, qui passe la sonde
d'appels d'outils dans nos tests. La clé doit être fournie par une variable
d'environnement, par exemple `MISTRAL_API_KEY` :

```dotenv
MISTRAL_API_KEY=remplacez-par-votre-cle
```

La CLI charge `.env` depuis le répertoire courant au démarrage, sans remplacer
les variables déjà définies. Si la variable choisie s'appelle autrement,
modifiez `api_key_env` dans le profil. Ne mettez jamais la clé dans le TOML et
ne committez jamais `.env`.

Contrairement à Ollama local, ce choix envoie les conversations et les
résultats des outils à un service cloud tiers, même en HTTPS. Il peut être
pertinent sur une machine sans GPU/RAM suffisante, mais il implique d'accepter
les conditions, la conservation, la localisation et la tarification de Mistral.
`allow_remote_data = true` est donc obligatoire et doit être une décision de
l'utilisateur, pas un défaut silencieux.

### Hôte distant et consentement

Un hôte non loopback est refusé à la construction du fournisseur :

```text
refusing to contact non-loopback model host api.example.org:
set ai.allow_remote_data = true after reviewing docs/security.md
```

`allow_remote_data = true` est une décision explicite : elle autorise l'envoi
du contenu des conversations, des résultats d'outils et, le cas échéant, des
pièces jointes au service distant. Les données généalogiques ne doivent y être
envoyées qu'après avoir examiné les conditions de ce service. Voir
[`security.md`](security.md).

### Appels d'outils

L'adaptateur transmet les `ToolSpec` sous la forme OpenAI `type: "function"` et
demande `tool_choice: "auto"`. Il analyse les `tool_calls` de la réponse,
convertit leurs arguments JSON et refuse une réponse dont les arguments ne sont
pas du JSON valide. Les outils eux-mêmes sont définis dans
`genea-orchestrator` :

| Outil | Effet |
| --- | --- |
| `person.search` | lecture immédiate |
| `person.get` | lecture immédiate |
| `tree.render` | lecture immédiate |
| `timeline.render` | lecture immédiate |
| `person.create` | proposition |
| `relationship.create` | proposition |
| `event.create` | proposition |
| `source.create` | proposition |
| `source.attach` | proposition |

Un appel d'écriture ne modifie jamais la base : il crée une proposition en
attente, que l'humain accepte ou rejette.

### Santé et erreurs

`ModelProvider::health_check` interroge `GET <base_url>/models` et vérifie que
le modèle configuré y est annoncé. `genea ai status` et `genea doctor` utilisent
ce contrôle : un serveur qui répond mais ne connaît pas le modèle configuré est
signalé comme défaillant.

Cette vérification ne suffit pas à prouver l'appel d'outils. Certains petits
modèles annoncent la capacité `tools`, puis écrivent un pseudo-appel JSON ou du
pseudo-code dans le texte au lieu du champ structuré `tool_calls`. Genea
n'exécute volontairement pas ces pseudo-appels : interpréter du texte libre
comme une commande serait fragile et dangereux. Utilisez :

```powershell
genea ai probe
```

La sonde demande une recherche fictive `person.search` sans exécuter l'outil ni
lire la base. Elle réussit seulement si le modèle produit un vrai `tool_call`
structuré. Choisissez pour Genea un modèle qui passe cette sonde, pas seulement
un modèle présent dans `/models`.

Les erreurs sont typées :

- `Unavailable` : hôte distant sans consentement, service injoignable ;
- `Unsupported` : capacité non déclarée (outils, format structuré, pièces
  jointes) ;
- `InvalidRequest` : URL ou requête invalide ;
- `Transport` : échec réseau ou HTTP ;
- `Provider` : réponse HTTP non 2xx, JSON invalide, arguments d'outil invalides.

Le corps d'une erreur HTTP est tronqué à 2000 caractères dans le message.

## Ajouter un fournisseur

1. Créer un crate qui dépend de `genea-ai-api` uniquement.
2. Implémenter `ModelProvider` et déclarer des capacités exactes.
3. Construire le fournisseur uniquement après toute validation de sécurité
   nécessaire (consentement distant, schéma d'URL, limites de taille).
4. Ajouter des tests de contrat : réponse texte, appel d'outil, capacité
   absente refusée, erreur de transport.
5. Brancher le nom du fournisseur dans `build_provider` (CLI) ou injecter
   l'implémentation dans les interfaces.

Le domaine, le stockage et l'orchestrateur ne changent pas.

## Limites actuelles

- L'adaptateur compatible OpenAI implémente le streaming SSE et
  l'orchestrateur le consomme lorsque `streaming` est déclaré. La CLI et
  l'onglet Assistant du web affichent les deltas progressivement ; la TUI
  n'affiche encore que la réponse finale du tour.
- Aucun moteur GGUF n'est intégré ; un serveur externe est requis.
- `vision` transmet les images en `data:` URL si le serveur l'accepte ; aucune
  interface du MVP ne joint d'image à une conversation.
- `audio` est déclaré dans le contrat mais aucun adaptateur ne l'implémente.
- Aucune gestion de budget de tokens : l'orchestrateur conserve une fenêtre
  fixe de messages (`MAX_HISTORY_MESSAGES`) et `max_context_tokens` n'est
  qu'une information de capacité.
