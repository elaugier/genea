# Sécurité et vie privée

## Modèle de menace

`genea` est conçu pour un usage **local et mono-utilisateur**. Les actifs à
protéger sont :

- le contenu généalogique : identités, dates, lieux, relations, notes ;
- les sources et les médias, potentiellement des documents de famille ;
- l'historique des conversations et les propositions ;
- les secrets d'accès aux fournisseurs de modèle distants.

Le modèle ne suppose pas un serveur multi-tenant, ni une isolation entre
utilisateurs du même compte système. Il cherche à empêcher :

1. l'exposition accidentelle du serveur web sur le réseau ;
2. l'envoi silencieux de données à un service distant ;
3. l'exécution automatique d'une extension non approuvée ;
4. l'écriture par l'IA sans confirmation humaine ;
5. une écriture déclenchée par un site tiers ou sans confirmation explicite ;
6. la fuite de secrets dans les fichiers de configuration ou les journaux.

## Données au repos

La base SQLite, les médias, les exports et les sauvegardes sont **en clair**.
Il n'existe ni chiffrement de la base, ni coffre de clés dans ce MVP. La
protection repose sur :

- les droits du système de fichiers du compte utilisateur ;
- le chiffrement de disque du système d'exploitation, s'il est activé ;
- la conservation contrôlée des sauvegardes.

Recommandations :

- placer `data/` dans un répertoire accessible uniquement à votre compte ;
- ne pas synchroniser `data/` vers un service tiers sans en évaluer les
  conséquences ;
- chiffrer les sauvegardes avant de les déplacer ;
- traiter `genea export` et `genea backup` comme des copies sensibles.

La suppression ordinaire est un archivage logique restaurable. La purge
physique exige une confirmation textuelle, saisie par la personne qui accepte
la proposition de purge et jamais lue dans la proposition elle-même, et supprime la ligne de la base
actuelle, mais elle ne réécrit pas les sauvegardes, exports ou copies déjà
créés : ces fichiers peuvent toujours contenir la donnée purgée.

Le fichier `genea.toml` ne contient aucun secret. La clé d'API est lue dans la
variable d'environnement nommée par `ai.api_key_env`. Au démarrage, la CLI peut
compléter l'environnement depuis un fichier `.env` du répertoire courant, sans
remplacer les variables déjà définies. Ce fichier est ignoré par Git, mais il
reste un fichier sensible en clair : protégez-le par les droits du compte et ne
le copiez pas dans une sauvegarde non chiffrée. La clé n'est jamais écrite
dans la base, dans l'export ou dans les journaux applicatifs.

## Interface web

### Écoute loopback uniquement

`genea_web::serve` refuse toute adresse dont l'IP n'est pas loopback :

```text
the web server may only bind to a loopback address, not 0.0.0.0
```

Cette vérification intervient **avant** `TcpListener::bind`. Il n'existe pas
d'option pour écouter sur une interface LAN. Pour un accès à distance, utilisez
un tunnel authentifié et chiffré dont vous maîtrisez la configuration ; ce
n'est pas pris en charge par l'application.

### Vérification de `Host`

Chaque requête doit porter un en-tête `Host` dont l'autorité est exactement
`localhost`, `127.0.0.1` ou `[::1]`, avec un port facultatif. Les autres
autorités, y compris les noms qui résolvent vers la boucle locale, sont
refusées avec HTTP 403. Cette règle protège contre le DNS rebinding : un nom de
domaine contrôlé par un attaquant peut résoudre vers `127.0.0.1`, mais son
en-tête `Host` ne sera pas accepté.

### Vérification de `Origin`

Si l'en-tête `Origin` est présent, son schéma doit être `http://` ou
`https://` (sans tenir compte de la casse) et son autorité doit satisfaire la
même règle loopback. Un `Origin` présent mais illisible est refusé, comme un
`Host` illisible. Une page distante ne peut donc pas déclencher une requête
cross-origin acceptée.

### En-têtes de réponse

Toutes les réponses, y compris les refus `403` du garde local, reçoivent :

| En-tête | Valeur |
| --- | --- |
| `Content-Security-Policy` | `default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'` |
| `X-Content-Type-Options` | `nosniff` |
| `X-Frame-Options` | `DENY` |
| `Referrer-Policy` | `no-referrer` |
| `Cache-Control` | `no-store` |

Les assets sont embarqués dans le binaire et servis depuis la même origine.
Aucun script ou style distant n'est autorisé. L'interface ne peut pas être
intégrée dans une iframe et ne met pas en cache les réponses sensibles.

### Écritures médiées par propositions

Les routes de lecture ne modifient rien. L'[ADR 0007](adr/0007-web-proposals-write-token.md)
décrit le circuit des propositions :

```text
POST /api/proposals
POST /api/proposals/{id}/accept
POST /api/proposals/{id}/reject
```

La création enregistre une
proposition avec l'acteur `web:browser` ; l'acceptation déclenche le même
circuit applicatif que la TUI (`Application::accept_proposal`), avec
confirmation humaine explicite, acteur `user` et audit complet. Le rejet ne
modifie aucune entité.

`POST /api/chat` exécute un tour de conversation via l'orchestrateur configuré
et renvoie des server-sent events (`delta`, puis `done` ou `error`). Il écrit
l'historique de conversation et peut créer des propositions avec l'acteur
`ai:<provider>` ; il ne peut pas créer de personne, relation, événement ou
source directement. Le mode `router` sans orchestrateur répond `503`.

Les imports de fichiers demandés par l’utilisateur ont deux étapes.
`POST /api/files/{gedcom|backup}/preview` analyse un fichier sans écrire.
Après confirmation dans l’interface, `POST /api/files/{gedcom|backup}/apply`
valide le fichier puis importe les entités via les services applicatifs.
Le serveur limite les corps à 64 Mio en GEDCOM et à 128 Mio en JSON, traite
une opération de fichier à la fois et exige le même jeton pour l’analyse,
l’import et les téléchargements de fichiers généalogiques.

Toute requête mutante exige l'en-tête `X-Genea-Write` portant un jeton
aléatoire généré par instance de serveur et servi par `GET /api/write-token`
(même origine uniquement). La comparaison est en temps constant et le contrôle
a lieu avant la lecture du corps de la requête. Le jeton n'est pas un secret
durable : il change à chaque démarrage.

### Jeton d'écriture et CSRF

Le jeton complète les contrôles `Host`/`Origin` :

- un site tiers ne peut pas lire `/api/write-token` à cause de la same-origin
  policy ;
- il ne peut pas envoyer une requête cross-origin avec une `Origin` locale
  valide ;
- un formulaire HTML inter-site ne peut pas produire l'en-tête personnalisé
  `X-Genea-Write`.

Le jeton ne protège pas contre un processus local malveillant : celui-ci peut
lire `/api/write-token` et l'utiliser. Il ne remplace pas une authentification.

### Absence d'authentification persistante

Le serveur n'a **pas** de mot de passe ni de session. Le jeton d'écriture
protège contre les requêtes inter-sites, pas contre un processus local : tout
programme local disposant d'un accès à la boucle locale peut se connecter à
`127.0.0.1:7777` et lire le jeton. Les protections `Host` et
`Origin` visent les navigateurs et le DNS rebinding, pas un processus local
malveillant. Ne lancez pas le serveur sur une machine partagée si les données
sont sensibles.

### WebSocket

`/api/events` diffuse des `UiEvent` (entité créée ou mise à jour, proposition
décidée) pour rafraîchir l'interface. Le canal est en lecture seule et suit les
mêmes contrôles `Host`/`Origin`. Il ne transporte pas de commande d'écriture.

## Fournisseurs de modèle

### Fournisseur `fake`

Aucun accès réseau, aucun fichier lu, aucun état conservé. C'est le choix par
défaut et le seul nécessaire pour un fonctionnement entièrement hors ligne.

### Hôte loopback

Un serveur `llama-server` ou Ollama sur `127.0.0.1` ne nécessite pas
`allow_remote_data`. Les données ne quittent pas la machine, mais elles sont
tout de même transmises au processus local du serveur de modèle ; vérifiez
l'origine de ce logiciel et son modèle.

### Hôte distant

Un hôte non loopback est refusé à la construction :

```text
refusing to contact non-loopback model host api.example.org:
set ai.allow_remote_data = true after reviewing docs/security.md
```

Activer `allow_remote_data = true` autorise l'envoi :

- du texte des messages de la conversation ;
- des résultats des outils de lecture (personnes, événements, arbre,
  chronologie) ;
- des pièces jointes, si `vision = true` et qu'une interface en fournit ;
- du nom de modèle et des paramètres de génération.

Cela peut inclure des données personnelles de personnes vivantes. N'activez
cette option qu'avec un service dont les conditions, la conservation et la
localisation vous conviennent. Utilisez HTTPS pour un hôte distant.

HTTPS protège le transport, mais ne rend pas un service cloud local ou privé :
avec une API comme Mistral, le fournisseur reçoit le contenu nécessaire à la
génération et peut appliquer ses propres règles de conservation, de traitement
et de facturation. Pour des données très sensibles ou concernant des personnes
vivantes, un modèle servi sur `127.0.0.1` reste le choix le plus protecteur.

Une machine du réseau local (`192.168.x.x`, `10.x.x.x`, `172.16.x.x`…) est
aussi un hôte distant au sens de cette règle : seules les adresses loopback
sont considérées locales. Ollama en HTTP simple sur le réseau domestique ne
chiffre pas les requêtes ; un autre appareil capable d'observer le réseau peut
lire les prompts et les réponses. Cette configuration peut être acceptée
explicitement sur un réseau privé maîtrisé, mais il ne faut pas la présenter
comme un chiffrement ou une isolation. Pour un réseau moins sûr, utilisez un
tunnel SSH vers `127.0.0.1` ou un point de terminaison HTTPS.

L'URL de base est validée : schéma `http` ou `https` uniquement, hôte présent.
Un certificat invalide provoque une erreur de transport ; il n'existe pas
d'option pour désactiver la vérification TLS.

### Clés d'API

- `api_key_env` contient un **nom de variable**, jamais la valeur.
- La clé est envoyée uniquement en en-tête `Authorization: Bearer` au serveur
  configuré.
- Elle n'apparaît pas dans les messages d'erreur produits par l'application.
- Évitez de la passer sur la ligne de commande, où elle serait visible dans
  l'historique du shell. Préférez une variable d'environnement de session, un
  fichier `.env` local non commité ou un gestionnaire de secrets.
- `.env` n'est lu que depuis le répertoire courant au démarrage de la CLI. Les
  variables déjà présentes dans l'environnement ne sont pas remplacées.

### Journaux

Les journaux de tracing enregistrent les identifiants, méthodes, statuts et
durées. Ils ne journalisent pas le contenu des conversations. Les erreurs HTTP
du fournisseur incluent un extrait du corps de réponse (2000 caractères
maximum) ; un service distant pourrait y refléter des données sensibles.
Traitez les journaux avec la même prudence que les données.

### Écritures proposées

Un modèle ne peut jamais écrire directement. Les outils d'écriture produisent
une `ProposedMutation` persistée avec le statut `pending`. L'acceptation passe
par un service applicatif et inscrit dans l'audit l'acteur
`<approbateur>-approved:<proposer>:<proposal_id>`, qui nomme l'approbateur.
Rejeter une proposition ne modifie
aucune entité. Voir l'ADR [0004](adr/0004-human-approved-ai-writes.md).

## Extensions

### Confiance explicite

Un manifeste est une donnée. `ExtensionManifest::load` ne lance aucun
processus. `ExtensionHost::launch` exige `TrustDecision::Approved` ; la CLI
exige `--approve` à la première exécution. L'approbation est alors persistée
dans `<données utilisateur>/extension-approvals.json` avec les empreintes
SHA-256 du manifeste et de l'exécutable : les appels suivants ne sont permis
que pour ces octets exacts, un binaire ou un manifeste modifié est refusé
jusqu'à réapprobation, et `genea ext revoke --id` retire l'approbation. Une
extension refusée produit une erreur avant `spawn`.

### Processus non isolé

Une extension approuvée s'exécute comme un processus enfant avec les privilèges
de votre compte. Elle peut lire les fichiers auxquels vous avez accès, ouvrir
des sockets et écrire sur le disque. **Le protocole n'est pas un bac à sable.**
Les permissions limitent ce que l'hôte lui transmet, pas ce que le processus
peut faire. N'approuvez qu'un code que vous avez examiné ou dont vous trustez
la source.

### Restrictions de manifeste

- Pas de point d'entrée absolu.
- Pas de composant `..`.
- Pas de caractère de contrôle.
- Identifiant restreint à un jeu de caractères sûr.
- Version de protocole exacte (`1`).
- Permissions inconnues refusées.

Un chemin explicite (`--entrypoint`, `launch_with_entrypoint`) est une facilité
de développement qui peut désigner un binaire arbitraire. Il est refusé dans
les builds de production de la CLI et reste soumis à l'approbation.

### Données transmises

`call_person_tool` vérifie `person:read` et `event:read` avant de construire le
contexte. Le contexte contient l'identité, le nom, le sexe, les notes,
les événements et leurs participants. Il ne contient ni chemins de fichiers, ni
adresses, ni secrets, ni autres personnes. Une permission manquante produit
`PermissionDenied` et aucun envoi.

### Délais et cycle de vie

Chaque requête a un délai (10 s par défaut). Le processus est tué à la
destruction de l'hôte (`kill_on_drop`), et `shutdown` laisse deux secondes
avant une terminaison forcée. Une extension qui ne répond pas ne peut pas
bloquer indéfiniment l'appelant.

## Médias

Le magasin local est adressé par contenu :

1. les octets sont hachés en SHA-256 ;
2. la clé doit être un hash hexadécimal minuscule valide ;
3. l'écriture se fait dans un fichier temporaire puis par renommage atomique ;
4. l'objet final vit sous `<racine>/<deux premiers caractères>/<sha256>`.

Aucun chemin fourni par l'utilisateur ou par une extension n'atteint
directement le système de fichiers. Le endpoint `/api/media/{id}` ne prend
qu'un identifiant de média ; la clé de stockage est lue dans la base, jamais
dans l'URL. Le nom de fichier téléchargé est assaini avant d'être placé dans
`Content-Disposition`.

L'interface web peut téléverser des images et des PDF : les octets sont
placés en attente et les métadonnées ne sont enregistrées qu'après acceptation
humaine. Le type déclaré doit correspondre à la signature binaire, au
téléversement puis de nouveau à l'acceptation de la proposition.

`/api/media/{id}` n'affiche `inline` que les types d'une liste blanche (JPEG,
PNG, GIF, WebP, PDF) dont la signature binaire confirme le type enregistré.
Tout autre média est servi en `application/octet-stream` avec
`Content-Disposition: attachment`, toujours avec `nosniff` : un contenu HTML
ou texte n'est jamais rendu dans l'origine de l'application.

## Audit et provenance

Chaque lot d'écriture contient ses entrées d'audit et est validé dans la même
transaction SQLite que les mutations. Les acteurs sont des chaînes stables :

- `user` : action humaine directe ;
- `ai:<provider>` : proposition d'un modèle ;
- `<approbateur>-approved:<proposer>:<proposal_id>` : acceptation, l'acteur
  nommant l'approbateur ;
- `extension:<id>` : réservé aux intégrations futures.

L'audit n'est pas modifiable depuis les interfaces web ou TUI. Il ne protège
pas contre une modification directe du fichier SQLite par quelqu'un qui a accès
au compte.

## Chaîne d'approvisionnement et réseau

- Les dépendances Rust sont déclarées et verrouillées par `Cargo.lock`.
- Aucun crate n'active `unsafe` ; le workspace interdit `unsafe_code`.
- Le fournisseur `fake` ne fait aucun accès réseau.
- L'adaptateur OpenAI n'appelle que l'URL configurée : les redirections HTTP
  ne sont pas suivies, une réponse `3xx` est une erreur du fournisseur.
- Le serveur web n'émet aucune requête sortante en dehors du fournisseur de
  modèle configuré ; l'onglet Assistant applique donc les mêmes règles
  `allow_remote_data` que la CLI et la TUI.
- Le premier build télécharge les dépendances Cargo ; ensuite, l'exécution hors
  ligne avec `fake` ne nécessite aucun réseau.

## Limites factuelles

- Pas de chiffrement au repos, ni de base chiffrée, ni de coffre de clés. Pour la beta, la protection recommandée est le chiffrement de disque du système (BitLocker, FileVault ou LUKS) ; un prototype de chiffrement applicatif doit précéder toute promesse de chiffrement intégré.
- Pas d'authentification HTTP ; tout processus local peut lire l'interface et
  le jeton d'écriture. Le jeton n'est pas un contrôle d'accès.
- Pas de bac à sable pour les extensions approuvées ; elles sont donc expérimentales, désactivées par défaut et hors du parcours grand public.
- Pas de signature ni de vérification d'intégrité des manifestes.
- Pas d’authentification par compte ni de verrouillage de compte. Les écritures web ont une limitation de débit locale en mémoire, par famille de routes (120 propositions/minute, 12 tours de chat, 20 opérations de fichiers, 30 téléversements de médias ; les requêtes sans jeton valide ont leur propre compteur), suffisante contre les boucles et la force brute simple mais pas contre un processus local déjà autorisé.
- Pas de politique de rétention ou d'effacement automatique des conversations.
  L'onglet Assistant conserve l'historique dans SQLite et permet de reprendre
  une conversation après rechargement ; il n'existe pas encore de purge ou
  d'effacement dédié dans l'interface.
- L'import GEDCOM reste limité à un sous-ensemble de la norme. Le parseur est
  borné (64 Mio, 1 000 000 lignes, 500 000 lignes structurées) et rejette les
  fichiers sans enregistrement de niveau 0, mais la compatibilité avec tous les
  exports tiers n'est pas garantie. Les médias GEDCOM (`OBJE`) ne sont pas
  importés. L'interface web permet désormais de téléverser des images/PDF vers
  une zone de stockage intermédiaire, puis de n'enregistrer les métadonnées
  qu'après acceptation humaine. Les octets d'une proposition rejetée, en échec
  ou jamais créée sont supprimés s'ils ne sont référencés par rien d'autre ;
  `genea media-gc` liste (et, avec `--apply`, supprime) les fichiers que plus
  aucun média ni aucune proposition ouverte ne référence.
- Le chat web applique une limite de 12 tours/minute et l'orchestrateur borne
  les appels d'outils à `MAX_TOOL_ROUNDS` ; ces garde-fous ne remplacent pas un
  quota fournisseur ou une authentification.
- `allow_remote_data` est un consentement global, pas une liste d'hôtes
  autorisés ; changez `base_url` avec la même prudence.

Signaler une vulnérabilité : la politique publique de divulgation est décrite
dans [`SECURITY.md`](../SECURITY.md) : signalement privé via l’onglet Security de <https://github.com/elaugier/genea>. Ne publiez jamais de données
généalogiques réelles dans un rapport ou une reproduction.
