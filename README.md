# genea

Une généalogie locale, conversationnelle et vérifiable.

`genea` est un assistant conversationnel de recherche généalogique. Posez une
question dans le terminal, puis ouvrez dans le navigateur les fiches, les
arbres et les chronologies liés à la réponse. L’interface web permet aussi de
relire les notes et de joindre des médias. Les données restent dans une base
SQLite et un répertoire de médias que vous contrôlez. Les opérations importantes
restent accessibles par des commandes explicites, sans modèle de langage.

Ce dépôt contient un MVP fonctionnel, pas une maquette :

- personnes, noms multiples, relations, événements, sources, assertions et
  médias ;
- recherche multi-entités et rendu d'un arbre familial sur plusieurs
  générations ;
- propositions d'écriture par l'assistant, **jamais appliquées sans
  confirmation humaine** ;
- interface terminal (Ratatui/Crossterm) et interface web locale avec
  propositions, assistant en streaming et notifications WebSocket ;
- export JSON, sauvegarde cohérente, journal d'audit et migrations versionnées ;
- protocole d'extension JSON-RPC sur stdio, avec un exemple exécutable ;
- fournisseur de modèle déterministe hors ligne et adaptateur compatible
  OpenAI pour `llama-server`, Ollama ou une API distante consentie.

## L'IA est-elle embarquée ?

Non. `genea` ne contient ni modèle de langage ni moteur GGUF dans son binaire.
Le fournisseur `fake`, actif par défaut, est seulement un moteur de règles de
test : ce n'est pas une IA. Pour utiliser un vrai modèle local comme
`gemma4:e4b`, il faut le servir séparément avec Ollama ou `llama-server`, puis
configurer l'adaptateur compatible OpenAI de `genea`. Le modèle peut donc être
local et hors Internet, mais il reste un processus externe à `genea`.

Exemple Ollama sur la même machine :

```powershell
ollama pull gemma4:e4b
ollama serve
```

```toml
[ai]
provider = "openai"
base_url = "http://127.0.0.1:11434/v1"
model = "gemma4:e4b"
allow_remote_data = false
```

Puis vérifiez non seulement la connexion, mais la capacité réelle d'appel
d'outils :

```powershell
genea ai status
genea ai probe
```

La sonde n'exécute aucun outil et ne lit pas la base ; elle vérifie seulement
que le modèle produit un `tool_call` structuré. Un modèle peut répondre en
texte et pourtant être inutilisable pour l'assistant généalogique s'il écrit
un pseudo-appel au lieu de ce champ structuré. Ce point est important pour les
petits modèles : ne retenez un modèle comme `phi4-mini` que si cette sonde
passe réellement avec votre version d'Ollama.

Si Ollama tourne sur une autre machine du réseau, même privée, `base_url` n'est
plus loopback : `allow_remote_data = true` devient obligatoire. En HTTP simple,
les conversations et résultats d'outils circulent alors en clair sur ce réseau
local ; ne le faites que sur un réseau que vous contrôlez. Voir
[`docs/providers.md`](docs/providers.md) et [`docs/security.md`](docs/security.md).

Deux profils prêts à l'emploi sont fournis :

- [`config/ollama-local.toml`](config/ollama-local.toml) : modèle local
  `gemma4:e4b` via Ollama, choix recommandé pour la confidentialité ;
- [`config/mistral-cloud.toml`](config/mistral-cloud.toml) : API Mistral,
  utile sur une machine sans GPU/RAM suffisante, mais les conversations et
  résultats d'outils partent alors chez un service tiers et l'usage peut être
  facturé.

Exemples de vérification :

```powershell
genea --config config/ollama-local.toml ai probe
genea --config config/mistral-cloud.toml ai probe
```

Le choix du fournisseur appartient à l'utilisateur. `genea` ne pilote ni GPU,
ni NPU : il parle HTTP à un serveur de modèle ; l'utilisation éventuelle du
GPU/NPU dépend de ce serveur et de son backend.

## Démarrage rapide

Sous Windows, décompressez l’archive et double-cliquez sur **Ouvrir Genea.cmd**.
La conversation s’ouvre dans le terminal. Les données restent dans `%LOCALAPPDATA%\Genea`
entre les lancements et les mises à jour de l’archive.

- `/voir` ouvre dans le navigateur le dernier résultat de la conversation.
- `/medias "Prénom Nom"` ouvre ses pièces jointes. Après un téléversement,
  acceptez la proposition dans le terminal avec la commande affichée.
- `/fichiers` ouvre l’import GEDCOM, l’export et la sauvegarde.
- `/nouveau "Prénom Nom"` crée une première fiche sans modèle.

Le navigateur s’ouvre à la demande sur une adresse locale pendant la session.
Pour connecter un vrai modèle, suivez la section précédente avec le
`genea.toml` affiché dans le terminal, puis relancez Genea.

La commande `genea launch --demo` démarre une session séparée avec un arbre
fictif et quelques commandes simulées. Essayez `arbre de Marcel Verdier`, puis
`/voir`. Toutes les commandes, `launch` compris, lisent le même fichier par
défaut : `./genea.toml` s'il existe dans le répertoire courant (projet créé
avec `init`), sinon celui du dossier de données utilisateur. Le chemin chargé
est affiché au lancement ; `genea --config chemin/vers/genea.toml launch`
désigne explicitement un autre projet. La commande `genea launch --web`
ouvre directement l’interface web complète pour les sessions dans le navigateur.

### Développement depuis les sources

Prérequis : Rust 1.89 ou plus récent et un compilateur C pour `rusqlite`
(`bundled`). Le reste ne demande ni GPU, ni service externe, ni modèle.

```powershell
cargo build --workspace
cargo run -p genea-cli -- init --demo
cargo run -p genea-cli -- tui
```

`init --demo` crée `genea.toml`, `data/genea.db`, `data/media`, puis charge un
jeu de données entièrement fictif. Une proposition en attente est incluse pour
montrer le circuit de confirmation.

Pour l'interface web :

```powershell
cargo run -p genea-cli -- init --demo
cargo run -p genea-cli -- serve
# ouvrir http://127.0.0.1:7777
```

Le serveur refuse toute adresse non loopback. L'interface web lit l'arbre et
la chronologie, crée des propositions (personne, relation, événement, source)
et décide des propositions en attente (ADR 0007) ; l'onglet Assistant converse
avec le fournisseur configuré et affiche la réponse en streaming (ADR 0008).
Aucune mutation n'est jamais appliquée sans confirmation humaine.

### Conversation avec le fournisseur factice

```powershell
cargo run -p genea-cli -- ai chat "cherche Aurélie"
cargo run -p genea-cli -- ai chat "arbre de Marcel Verdier"
cargo run -p genea-cli -- ai chat "crée une personne Jeanne Martin"
cargo run -p genea-cli -- proposals list --status pending
cargo run -p genea-cli -- proposals accept <id>
```

Le fournisseur `fake` est un moteur de règles déterministe. Il ne s'agit pas
d'un modèle de langage : il reconnaît quelques formulations françaises et
anglaises et exerce le pipeline complet (outils, propositions, audit).

## Commandes principales

| Commande | Rôle |
| --- | --- |
| `genea init [--demo]` | crée la configuration, la base et les médias |
| `genea doctor` | vérifie stockage, connectivité du fournisseur et présence du modèle configuré |
| `genea demo` | charge le jeu fictif (refusé si des personnes existent) |
| `genea tui` | ouvre l'interface terminal |
| `genea serve [--address 127.0.0.1:7777]` | démarre l'interface web locale |
| `genea people list/show/add` | liste, consulte ou crée une personne |
| `genea relationships add` | crée un lien parent/enfant, conjoint ou fratrie |
| `genea events add` | crée un événement et ses participants |
| `genea sources add` | crée une source documentaire |
| `genea search <texte>` | recherche multi-entités |
| `genea proposals list/accept/reject` | examine et décide les propositions |
| `genea export [-o fichier]` | exporte toutes les données structurées en JSON |
| `genea export gedcom [-o fichier]` | exporte les données au format GEDCOM 5.5.1 |
| `genea import gedcom <fichier>` | importe un GEDCOM 5.x (sous-ensemble, voir ci-dessous) |
| `genea import json <fichier>` | restaure un export JSON genea versionné |
| `genea backup <destination>` | sauvegarde composite (base + médias) dans un nouveau répertoire |
| `genea reindex` | reconstruit les colonnes de recherche dérivées |
| `genea media-gc [--apply]` | liste, puis supprime avec `--apply`, les fichiers médias que plus rien ne référence |
| `genea restore <sauvegarde> --yes` | restaure une sauvegarde validée, après confirmation |
| `genea support-bundle <fichier.json>` | écrit un diagnostic relisable sans contenu généalogique |
| `genea ext list/call` | lit ou exécute une extension approuvée |
| `genea ai status/probe/chat` | état du fournisseur, sonde d'outils, conversation sans TUI |

Options globales : `--config <fichier>` (par défaut `./genea.toml` s'il
existe, sinon le `genea.toml` du dossier de données utilisateur), `--json` et `--verbose`. Les messages destinés à l'utilisateur sont en
français ; les identifiants, codes et schémas JSON sont stables et en anglais.

## Interface terminal

Commandes explicites (aucune IA requise) :

```text
/aide                       cette aide
/personnes [filtre]         liste ou recherche des personnes
/personne <nom|id>          fiche complète
/arbre [nom|id]             arbre (utilise la sélection courante)
/chronologie [nom|id]       chronologie d'une personne, ou globale
/voir [nom|id]              résultat de la conversation ou fiche dans le navigateur
/medias [nom|id]            ouvre les pièces jointes dans le navigateur
/fichiers                  ouvre l’import, l’export et la sauvegarde
/sources                    liste des sources
/propositions               toutes les propositions
/accepter [id] [PURGER]     accepte une proposition (PURGER pour une purge)
/rejeter [id]               rejette une proposition
/nouveau <nom>              crée une personne (action humaine directe)
/relation <parent|conjoint|fratrie> <a> <b> [nature]
/evenement <type> <nom> [date] [lieu]
/source <titre> [type]
/conversations              liste les conversations
/reprendre <id>             reprend une conversation enregistrée
/nouvelle                   démarre une nouvelle conversation
/etat                       état du stockage et du fournisseur
/quitter                    quitte
```

Le texte libre est envoyé au fournisseur configuré. Ses écritures ne sont
jamais appliquées directement : elles deviennent des propositions.
Les commandes qui ouvrent le navigateur sont disponibles avec `genea launch`.
Appuyez sur Échap pour revenir au chat depuis une vue du terminal.

## Interface web

Depuis le lanceur terminal, les vues web servent à lire les résultats, à
joindre des médias et aux opérations sur fichiers. Les propositions de médias
se décident dans le terminal. Pour une session entièrement dans le navigateur,
utilisez `genea launch --web` ou `genea serve`.

L'interface web reprend les lectures de la TUI et ajoute :

- un formulaire de proposition pour les personnes, relations, événements et
  sources ; les dates sont saisies librement (`1900`, `12/05/1900`,
  `vers 1900`, `entre 1900 et 1910`, …) et validées par le domaine ;
- un onglet Assistant qui envoie un message au fournisseur configuré et
  affiche la réponse en streaming (server-sent events) ;
- une liste des propositions avec acceptation ou rejet explicite.

Les modifications de fiches passent par des propositions. Le serveur exige le
jeton local `X-Genea-Write`, servi uniquement sur la boucle locale, pour les
décisions, le chat et les opérations sur les fichiers. Voir
[`docs/security.md`](docs/security.md) et l'[ADR 0008](docs/adr/0008-web-streaming-chat.md).

Dans **Import et sauvegarde**, le bouton d’analyse d’un GEDCOM 5.x en UTF-8
présente le contenu reconnu et les avertissements. Le bouton de confirmation
lance l’import. Le même écran propose un export GEDCOM 5.5.1 de l’arbre actif
et le téléchargement d’une sauvegarde JSON portable avec les pièces jointes
et la corbeille. Pour récupérer entièrement un arbre, restaurez cette sauvegarde
dans un arbre vide, par exemple sur une installation neuve. La restauration
ajoute les entités sans écraser celles déjà présentes. L’historique des
conversations, les propositions et l’audit restent dans la base SQLite locale.
L’interface accepte jusqu’à 64 Mio en GEDCOM et 128 Mio en JSON portable.
Les gros exports JSON avec médias restent possibles avec la CLI.

## Configuration

Le fichier par défaut est `genea.toml` dans le répertoire courant ; à défaut,
celui du dossier de données utilisateur (`%LOCALAPPDATA%\Genea`,
`~/Library/Application Support/Genea` ou `$XDG_DATA_HOME/genea`), créé par
`genea launch`. Les chemins
relatifs sont résolus par rapport au dossier du fichier de configuration. Un
exemple commenté est fourni dans [`config/example.toml`](config/example.toml).

```toml
[storage]
database = "data/genea.db"
media = "data/media"

[web]
address = "127.0.0.1:7777"

[ai]
provider = "fake"              # ou "openai"
base_url = "http://127.0.0.1:8080/v1"
model = "local-model"
api_key_env = "GENEA_API_KEY"  # nom de variable, jamais la clé elle-même
allow_remote_data = false      # obligatoire pour un hôte non loopback
timeout_secs = 120
max_context_tokens = 4096
max_output_tokens = 1024
temperature = 0.2
tool_calling = true
structured_output = false
vision = false
streaming = true

[extensions]
paths = []
```

Aucun secret n'est stocké dans le fichier : `api_key_env` désigne une variable
d'environnement. Au démarrage, la CLI charge aussi un fichier `.env` présent
dans le répertoire courant ; les variables déjà définies dans l'environnement
ne sont pas remplacées. `.env` est ignoré par Git et ne doit jamais être
commité. Contacter un hôte de modèle non loopback exige
`allow_remote_data = true`, après lecture de [`docs/security.md`](docs/security.md).

Pour Mistral, par exemple, `.env` peut contenir :

```dotenv
MISTRAL_API_KEY=remplacez-par-votre-cle
```

puis :

```powershell
genea --config config/mistral-cloud.toml ai status
```

Configuration locale avec `llama-server` :

```powershell
llama-server -m modele.gguf --port 8080
$env:GENEA_API_KEY = "local"
cargo run -p genea-cli -- ai status
cargo run -p genea-cli -- ai chat "cherche Aurélie"
```

Avec ce réglage, `provider = "openai"`, `base_url = "http://127.0.0.1:8080/v1"`.
Ollama expose une API compatible sur `http://127.0.0.1:11434/v1`. Voir
[`docs/providers.md`](docs/providers.md).

## Extensions

Les manifestes sont des données : les charger n'exécute rien. Une extension ne
démarre qu'après une décision de confiance explicite (`--approve` dans la CLI,
`TrustDecision::Approved` dans le code). Le point d'entrée doit être relatif au
répertoire du manifeste (jamais résolu via `PATH`), sans chemin absolu ni
`..`. Le processus démarre avec un environnement réduit : les clés d'API de
l'hôte ne lui sont pas transmises. Les permissions de lecture sont vérifiées avant tout transfert de données.

Exemple fourni : `extensions/examples/lifespan`, qui calcule une durée de vie à
partir des événements de naissance et de décès.

```powershell
cargo build -p genea-extension-lifespan
cargo run -p genea-cli -- ext list --manifest extensions/examples/lifespan/genea-extension.toml
cargo run -p genea-cli -- ext call \
  --manifest extensions/examples/lifespan/genea-extension.toml \
  --tool lifespan.compute --person "Marcel Verdier" --approve \
  --entrypoint target/debug/genea-extension-lifespan
```

Protocole, permissions et format des messages :
[`docs/extension-protocol.md`](docs/extension-protocol.md).

## Architecture du dépôt

| Crate | Responsabilité |
| --- | --- |
| `genea-domain` | modèle métier pur, dates généalogiques, validation |
| `genea-storage-api` | contrats stockage, propositions, recherche, conformance |
| `genea-storage-sqlite` | implémentation SQLite, migrations, audit, sauvegarde |
| `genea-media-local` | stockage de médias adressé par contenu (SHA-256) |
| `genea-ai-api` | contrat fournisseur et capacités déclaratives |
| `genea-ai-fake` | fournisseur déterministe hors ligne |
| `genea-ai-openai` | adaptateur HTTP compatible OpenAI |
| `genea-application` | services applicatifs, commandes, arbitrage, export |
| `genea-orchestrator` | boucle de conversation, outils typés, propositions |
| `genea-extensions` | manifestes, confiance, hôte JSON-RPC stdio |
| `genea-tui` | interface terminal |
| `genea-web` | serveur Axum embarqué, API lecture, propositions web, WebSocket |
| `genea-cli` | binaire `genea`, configuration et commandes |
| `tests/e2e` | parcours complet de bout en bout |
| `extensions/examples/lifespan` | extension d'exemple exécutable |

Le domaine ne dépend ni de SQLite, ni du réseau, ni d'un fournisseur de modèle,
ni d'une interface. Voir [`docs/architecture.md`](docs/architecture.md) et
[`docs/domain-model.md`](docs/domain-model.md).

## Documentation

| Document | Contenu |
| --- | --- |
| [`docs/architecture.md`](docs/architecture.md) | couches, flux, schéma, frontières |
| [`docs/domain-model.md`](docs/domain-model.md) | entités, dates, assertions, invariants |
| [`docs/providers.md`](docs/providers.md) | fournisseur `fake`, `llama-server`, Ollama, capacités |
| [`docs/extension-protocol.md`](docs/extension-protocol.md) | manifestes, permissions, JSON-RPC stdio |
| [`docs/security.md`](docs/security.md) | modèle de menace, web local, secrets, extensions |
| [`docs/adr/`](docs/adr/) | décisions d'architecture (0001 à 0008) |

## Données et sauvegarde

Par défaut :

```text
genea.toml
data/genea.db        # SQLite en mode WAL, schéma versionné
data/media/<xx>/<sha256>
```

- L'export JSON décrit toutes les entités structurées ; `--include-media` ajoute
  les octets des médias en base64 pour produire un fichier portable.
- `genea import json` restaure ce format en transaction atomique ; `--dry-run`
  valide sans écrire et `--skip-existing` ignore les entités déjà présentes.
- `genea backup <répertoire>` crée une sauvegarde composite : copie SQLite
  cohérente même pendant une écriture (`genea.db`), octets de tous les médias
  (`media/`) et un `manifest.json`. `genea restore <sauvegarde> --yes` accepte
  ce répertoire — les médias absents du magasin y sont recopiés — comme un
  ancien fichier `.db` seul, remplace la base après validation et conserve la
  base précédente dans une copie `*.pre-restore-*.bak`.
- `genea reindex` reconstruit les colonnes de recherche dérivées à partir des
  contenus stockés, après une mise à jour qui corrige la normalisation.
- Chaque écriture est un `WriteBatch` atomique : opérations et entrées d'audit
  sont validées dans la même transaction.
- Les mises à jour utilisent un numéro de révision ; une révision attendue
  obsolète produit un conflit, pas un écrasement silencieux.

## Import GEDCOM

`genea import gedcom <fichier>` lit un export GEDCOM 5.x et l'écrit dans la
base en une seule transaction atomique, avec une entrée d'audit
`import:gedcom` par entité. Le sous-ensemble pris en charge :

- `INDI` : noms (`NAME`, `GIVN`/`SURN`), `SEX`, événements `BIRT`, `DEAT`,
  `BAPM`, `CHR`, `BURI`, `OCCU`, `RESI`, `NATU`, `EMIG`, `IMMI` et `EVEN`
  typés (`TYPE`) ;
- `FAM` : `HUSB`/`WIFE` (relation conjugale), `CHIL` (filiations et
  qualificatif `PEDI` : biologique, adoptif, famille d'accueil, beau-parent,
  tuteur), événements `MARR` et `DIV` ;
- `SOUR` : notices sources et citations `SOUR` transformées en assertions de
  provenance, pointeurs `REPO` résolus vers le nom du dépôt ;
- `NOTE` : notes en place et pointeurs `@N1@` résolus vers les enregistrements
  de niveau 0 ;
- dates `ABT`/`BEF`/`AFT`/`BET…AND`/`FROM…TO`, mois français et anglais,
  lignes de continuation et `CONT`/`CONC`.

Les identifiants importés sont déterministes : `gedcom-<xref>` pour les
enregistrements, et pour les entités dérivées un identifiant construit sur ce
qu'elles décrivent (`gedcom-<xref>-<BALISE>-<n>` pour un événement,
`gedcom-r-<personne>-<personne>-<nature>` pour une relation,
`gedcom-a-<sujet>-<source>` pour une citation). Ajouter un enregistrement au
fichier ne renumérote donc pas les autres. Une base importée avec une version
antérieure porte encore les anciens identifiants (`gedcom-e<n>`,
`gedcom-r<n>`, `gedcom-a<n>`) : y réimporter le même fichier avec
`--skip-existing` recréerait événements, relations et citations. Relancer le même fichier échoue proprement ; `--skip-existing`
ignore les enregistrements déjà présents et `--dry-run` affiche l'analyse sans
rien écrire :

```powershell
genea import gedcom export.ged --dry-run
genea import gedcom export.ged --skip-existing
```

L'import est volontairement borné avant analyse : 64 Mio, 1 000 000 de lignes
et 500 000 lignes structurées maximum. Les lignes malformées sont signalées avec
leur numéro lorsque l'analyse peut continuer ; un dépassement de limite ou
l'absence totale d'enregistrement de niveau 0 rejette le fichier avant toute
écriture. Ces limites protègent la machine locale contre les fichiers
pathologiques tout en restant très au-dessus des arbres familiaux courants.

Ce n'est pas une implémentation complète de la norme : `OBJE`, `SUBM`, les
médias incorporés et la plupart des qualificatifs d'incertitude sont ignorés
avec un avertissement. La compatibilité exacte avec les exports de logiciels
tiers dépend de leur fidélité au GEDCOM 5.x ; testez d'abord avec `--dry-run` et
conservez le fichier d'origine. L'export GEDCOM est fourni symétriquement :

```powershell
genea export gedcom export.ged
```

`genea export gedcom` produit un fichier GEDCOM 5.5.1 (`HEAD`, `INDI`, `FAM`,
`SOUR`, `TRLR`) limité à l'espace de travail actif (la corbeille est exclue)
et couvrant le même sous-ensemble que l'import : noms, sexe,
notes, événements personnels et familiaux avec dates et lieux, filiations et
unions, sources et citations. Les identifiants importés (`gedcom.xref`) sont
réutilisés pour rester stables. Ce qui n'a pas d'équivalent GEDCOM —
relations de fratrie, médias, genres de noms, statuts d'assertion — est
signalé comme avertissement, jamais silencieusement omis ; les événements sans
balise dédiée partent en `EVEN` typé.

## Qualité

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets
cargo test --workspace
```

La politique de lint interdit `unsafe`, active Clippy `all` et `pedantic`, et
les tests de conformité partagés peuvent être réutilisés par un autre
fournisseur de stockage. Les tests d'intégration utilisent la vraie base SQLite
et le vrai magasin de médias, sans mock réseau.

La CI GitHub Actions (`.github/workflows/ci.yml`) exécute `fmt`, `clippy` avec
`-D warnings` et tous les tests sur Linux, Windows et macOS avec Rust 1.96.
Elle vérifie aussi la compilation avec Rust 1.89 sous Linux. Les deux tâches
utilisent le `Cargo.lock` versionné.

## Docker

Le développement et les releases passent par Docker pour ne dépendre d'aucun
OS hôte. Deux images sont fournies dans `docker/` :

- `Dockerfile.dev` : toolchain Rust + dépendances système. Monte le dépôt et
  exécute `fmt`, `clippy` et `test` :

  ```bash
  docker build -f docker/Dockerfile.dev -t genea-dev .
  docker run --rm -v "$PWD:/work" -w /work genea-dev cargo test --workspace
  docker run --rm -v "$PWD:/work" -w /work genea-dev cargo clippy --workspace --all-targets
  docker run --rm -v "$PWD:/work" -w /work genea-dev cargo fmt --all --check
  ```

- `Dockerfile.release` : cross-compilation des binaires `genea` (le SDK MSVC
  Windows est récupéré automatiquement au premier build) :

  ```bash
  docker buildx build -f docker/Dockerfile.release --target dist-linux-x86_64 \
      --output type=local,dest=dist/ .
  ```

  Cibles disponibles : `dist-linux-x86_64`, `dist-linux-aarch64` (binaires
  musl statiques), `dist-windows-x86_64`, `dist-windows-aarch64` (MSVC). Les
  artefacts sont nommés `genea-<os>-<arch>[.exe]` et déposés dans `dist/`.
  macOS peut être compilé en mode expérimental, mais les artefacts ne sont pas signés ni notarisés tant qu'aucun certificat Apple Developer ID n'est configuré.

## Préparer une release

Dans GitHub Actions, lancez le workflow **Release** avec **Run workflow**
sur la branche du commit candidat. Ce lancement exécute la CI et produit des archives
téléchargeables avec leurs sommes SHA-256, sans publication GitHub Releases.
Chaque archive inclut le binaire, la documentation, les profils d’exemple et
le SBOM. Le workflow extrait chaque archive et lance la démo avant de la livrer.

Pour publier après validation, le tag doit correspondre exactement à la
version du workspace dans `Cargo.toml`, par exemple `v0.1.0-beta.1` pour
`0.1.0-beta.1`. Mettez auparavant à jour `Cargo.lock` et le changelog.
Les versions avec un suffixe de préversion sont marquées comme telles sur
GitHub. Les crates du workspace sont distribuées via ces binaires et ne sont
pas prévues pour une publication sur crates.io.

## Décisions de diffusion

Les choix actuels de distribution et de sécurité sont consignés dans
[`docs/release-decisions.md`](docs/release-decisions.md) : beta Windows non
signée avec checksums, macOS expérimental non notarisé, extensions externes
expérimentales et désactivées par défaut, chiffrement applicatif différé au
profit documenté de BitLocker/FileVault/LUKS, suppression conçue comme
archivage/corbeille avec purge explicite, documentation utilisateur publiée à
terme via GitHub Pages.

## Édition, corbeille et purge

L'interface web permet de proposer la modification des personnes, événements,
relations, sources, assertions et métadonnées de médias. Chaque modification
transporte la révision affichée ; une révision obsolète produit un conflit au
lieu d'écraser une écriture concurrente. Comme pour les créations, rien n'est
appliqué directement par le navigateur : la modification devient une
proposition qu'un humain doit accepter.

La suppression ordinaire est une corbeille restaurable. Les lignes archivées
sont masquées des listes, recherches et vues actives ; leurs dépendances sont
également masquées de l'espace de travail lorsqu'elles ne peuvent plus être
interprétées. Les exports JSON portables complets conservent ces lignes afin
de ne pas transformer une sauvegarde en destruction silencieuse. L'export
GEDCOM, lui, représente l'espace de travail actif et exclut la corbeille.

La purge définitive est séparée de l'archivage. Elle exige que la ligne soit
dans la corbeille, que sa révision soit exacte et que le mot `PURGER` soit
saisi au moment d'accepter la proposition de purge (dans le navigateur,
`/accepter <id> PURGER` dans le terminal, ou
`genea proposal accept <id> --confirmation PURGER`) ; les dépendances structurelles restantes bloquent l'opération. Les
liens de médias vers la cible sont retirés dans la même transaction. Les
octets d'un média purgé sont supprimés lorsqu'aucun autre média ne partage la
même empreinte ; un échec de suppression d'objet est journalisé dans l'audit
`media.purge_blob_failed` et pourra nécessiter un nettoyage ultérieur. Une
purge ne modifie ni les sauvegardes ni les exports déjà créés.

## Limites factuelles du MVP

- L'interface web peut créer des propositions de création, correction,
  archivage, restauration ou purge et décider des propositions en attente
  (ADR 0007). Les imports de fichiers demandent leur propre confirmation.
  Le téléversement web d'images/PDF écrit d'abord les
  octets dans le magasin adressé par contenu, crée une proposition, puis
  n'enregistre les métadonnées et le lien qu'après acceptation ; les octets
  d'une proposition rejetée sont supprimés, et `genea media-gc` nettoie les
  fichiers orphelins restants.
- L'orchestrateur consomme le streaming des fournisseurs qui le déclarent
  (`ai.streaming`) : les tours de conversation passent par `stream`, les
  deltas sont exposés via `Orchestrator::chat_streaming`. La CLI et l'onglet
  Assistant du web affichent la réponse progressivement ; la TUI affiche la
  réponse complète une fois le tour terminé. L'onglet web liste les
  conversations persistées et permet de reprendre leur historique après un
  rechargement ; il n'existe pas encore d'effacement dédié des conversations.
- Il n'y a pas de moteur GGUF intégré : un modèle local doit être servi par
  `llama-server`, Ollama ou un service compatible.
- L'import GEDCOM couvre un sous-ensemble (voir « Import GEDCOM ») ; l'export
  GEDCOM couvre le même sous-ensemble, mais les relations de fratrie, les
  médias, les genres de noms et les statuts d'assertion n'y ont pas
  d'équivalent et sont signalés comme avertissements.
- Les extensions externes sont expérimentales, désactivées par défaut et hors du parcours grand public. L'extension d'exemple ne reçoit que les données d'une personne et de ses
  événements ; il n'existe pas encore de registre d'extensions distant.
- L'interface utilisateur est en français ; la CLI et les documents de
  conception sont en français, les identifiants et schémas en anglais.
- Le premier build télécharge les dépendances Cargo ; ensuite, l'exécution ne
  nécessite aucun réseau avec le fournisseur `fake`.

## Licence

MIT. Voir [`LICENSE`](LICENSE).
