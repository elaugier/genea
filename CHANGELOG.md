# Changelog

Toutes les modifications notables de ce projet sont consignées dans ce fichier.
Le format suit les principes de *Keep a Changelog* et le projet utilise des
versions sémantiques une fois publié.

## [Unreleased]

### Décisions de diffusion publique

- Beta Windows non signée avec checksums, en préparant une signature ultérieure compatible open source.
- macOS expérimental non signé/notarisé.
- Extensions externes expérimentales et désactivées par défaut.
- Chiffrement applicatif différé ; recommandation documentée de BitLocker/FileVault/LUKS.
- Documentation utilisateur destinée à être versionnée puis publiée via GitHub Pages.

### Corrigé (revue de code, stockage et architecture)

- Recherche : les colonnes dérivées (`search_text`, `date_sort`, …) sont reconstruisibles — nouvelle méthode `reindex` du contrat de stockage et commande `genea reindex` ; une base peuplée avant une correction de normalisation est signalée au démarrage au lieu de rester silencieusement introuvable.
- Sauvegarde : `genea backup` écrit un répertoire composite (base `SQLite` cohérente + octets des médias + `manifest.json`) au lieu de la seule base — une restauration ne laisse plus chaque `Media` pointer vers des octets absents ; `genea restore` accepte le répertoire composite (et restaure les médias, en sautant ceux déjà présents) comme l'ancien fichier `.db`.
- Imports : la règle `skip_existing` est implémentée une seule fois (`filter_json_import`) et partagée entre l'aperçu et l'import JSON, qui ne peuvent plus diverger ; un test compare les deux rapports sur le même fichier.
- Arbre : parcours par vagues avec lectures groupées (`relationships_for_people`, `events_for_people`, `people_by_ids` dans le contrat de stockage) — trois allers-retours par vague au lieu de trois par nœud.
- Architecture : les accesseurs de ports `repository()`/`media_store()` sont relégués aux tests (`#[doc(hidden)]`) ; le web, la CLI, la TUI et l'orchestrateur passent par des méthodes de service (`media_bytes` refuse désormais les médias archivés, `schema_version`, `list_sources`, `recent_audit`, `get_source`, `stage_media`, `media_target_exists`).
- Interface : les imports publient `UiEvent::BulkChanged { kind }` au lieu d'un `DataChanged` avec un identifiant synthétique (`gedcom-import`) qu'aucun consommateur ne pouvait recharger.

### Corrigé (revue de code, décisions de conception)

- Domaine : les messages de validation sont en français, comme le reste des erreurs visibles (ils alimentent directement la TUI et le web) ; `revision` passe en `u64` — la saturation à `u32::MAX` ne peut plus faire taire la détection de conflit.
- Filiation : une relation qui fermerait un cycle (une personne devenue son propre ancêtre) est refusée à la création, à la modification et à l'import GEDCOM/JSON ; l'invariant est porté par l'application, la validation du domaine restant intra-enregistrement.
- Audit : l'acteur d'une mutation issue d'une proposition nomme l'approbateur (`<approbateur>-approved:<proposant>:<id>`) au lieu d'un `user` anonyme ; la valeur est retrouvée depuis l'entrée d'audit `proposal.accept`.
- Extensions : l'approbation est persistée (SHA-256 du manifeste et de l'exécutable dans `extension-approvals.json`) ; un binaire ou un manifeste modifié est refusé jusqu'à réapprobation, `genea ext revoke --id` retire une approbation, et `--entrypoint` est refusé hors builds de développement.
- IA : les invariants de rôle des messages sont validés avant l'envoi au fournisseur (plus de 400 opaque) ; l'instruction de clôture après épuisement des outils part en message `user`, un `system` en fin de conversation n'étant pas accepté par tous les serveurs.
- Normalisation : les valeurs trimmées attendues par `validate()` sont réellement persistées (`normalized()` appliqué aux portes d'écriture et à l'import JSON).

### Corrigé (revue de code, lots 0 et 1)

- Propositions : la décision est un compare-and-set (`pending → applying → accepted/failed`) pris **avant** la mutation ; deux approbations concurrentes n'appliquent plus deux fois la même mutation, une erreur transitoire remet la proposition en attente et l'erreur d'origine n'est plus masquée.
- Purge : le mot `PURGER` contenu dans une proposition n'est plus pris en compte ; il doit être saisi à l'acceptation (navigateur, `/accepter <id> PURGER`, `genea proposal accept <id> --confirmation PURGER`).
- Web : une mise à jour d'événement ou de relation qui omet un champ est refusée (400) au lieu d'effacer la valeur existante ; `null` reste la façon explicite d'effacer.
- Médias : seuls JPEG, PNG, GIF, WebP et PDF confirmés par leur signature sont servis `inline` ; tout le reste est servi en `attachment`. Le type d'un média proposé est confronté aux octets à l'acceptation.
- Garde web : `Origin` illisible refusé, schéma insensible à la casse, autorités strictes, toute adresse `127.0.0.0/8` reconnue, en-têtes de sécurité présents aussi sur les `403`.
- IA : les redirections HTTP du fournisseur ne sont plus suivies ; une erreur de flux suivie d'une complétion est une erreur, plus de réponse « Aucune réponse générée. » fabriquée ; l'historique envoyé au modèle commence sur un tour utilisateur et écarte les échanges d'outils incomplets.
- Extensions : environnement vidé puis réduit à une liste blanche (les clés d'API ne sont plus héritées) ; le point d'entrée n'est plus cherché dans `PATH`.
- GEDCOM : `@@` est dé-échappé à l'import, les sauts de ligne ne peuvent plus forger d'enregistrement à l'export, `CONT` est un saut de ligne et `CONC` une concaténation brute ; les couples sont dédupliqués quel que soit l'ordre des conjoints.
- Domaine : validation unique des dates (bornes, forme d'intervalle, ordre), appliquée aussi à la désérialisation ; identifiants revalidés à la désérialisation ; libellés d'une seule ligne ; `other:` n'est retiré qu'une fois ; « féminin » reconnu.
- CLI : `launch` et les autres sous-commandes partagent le même fichier de configuration par défaut (`./genea.toml` s'il existe, sinon celui du dossier de données utilisateur) et le chemin chargé est affiché.
- TUI : le terminal est restauré sur erreur et sur panique.
- Web : `offset` réellement appliqué à la recherche de personnes et aux conversations ; libellé `create_media` ; reconnexion WebSocket avec temporisation croissante ; limites de taille de repli côté client.

### Corrigé (revue de code, lot 2)

- Propositions : une mutation structurellement invalide (personne sans nom, URL de source refusée, date impossible) est rejetée à la création au lieu d'échouer à l'acceptation ; une proposition au contenu illisible reste listée et rejetable sans masquer les autres.
- Application : arêtes d'arbre vers un nœud absent filtrées, import JSON refusant les références vers la corbeille, titres et propositions normalisés à la mise à jour, messages d'erreur de stockage en français, horloge injectée utilisée par la démonstration.
- Web : tour de chat annulé quand le client se déconnecte, conversation inconnue en 404, limiteur de débit par famille de routes avec compteur séparé pour les requêtes sans jeton.
- Stockage : jokers `LIKE` échappés dans les filtres, instantané lu dans une transaction, `append_message` atomique avec `NotFound`, `stats()` sur base vierge, révisions hors bornes signalées, chemin de sauvegarde non UTF-8 refusé, normalisation de `İ`/`ẞ`, `fsync` des médias avant renommage.
- IA : délai d'inactivité au lieu d'un délai total sur les flux, réassemblage des appels d'outils sans `index` ou avec `id` répété, arguments objet acceptés, identifiants d'appel uniques, bornes mémoire du décodeur, `confidence` hors bornes refusée, un seul tour à la fois par conversation, clé d'API masquée dans `Debug`, URL avec identifiants refusée, rappel dans le message système que les résultats d'outils sont des données.
- Extensions : un délai dépassé arrête le processus et invalide l'hôte ; clés inconnues du manifeste refusées ; dépendances du crate réduites ; l'exemple `lifespan` signale un décès antérieur à la naissance.
- CLI/TUI : `--nature` inconnue refusée, nom ambigu refusé dans la TUI, `/source` à plusieurs mots, `ext call` en échec quand l'outil signale une erreur, `.env` invalide non bloquant, `restore` par copie validée puis renommage atomique avec comparaison de chemins résolus.
- GEDCOM : xrefs dupliqués ou vides en avertissement, total réel des avertissements, `FAMC`/`FAMS` pendants, lieux invalides et années à deux chiffres signalés, xrefs de famille réservés, événements et médias non exportés signalés, résolution des personnes en temps constant ; fichier JSON sans entité refusé.
- Domaine : année à deux chiffres refusée dans les dates à barres obliques, `?` accepté sur un intervalle, relations typées limitées à deux participants, clé de stockage de média sans échappement de chemin.

### Corrigé (revue de code, contrats de stockage et suites)

- Stockage : la suppression physique n'est possible que sur une ligne archivée ; un lot de mutations sans entrée d'audit est refusé ; migrations décidées dans la transaction d'écriture ; refus du mode WAL signalé et taille du journal bornée ; un mutex empoisonné ne condamne plus le store ; type MIME validé avant l'écriture des octets.
- Médias : les octets d'une proposition rejetée, en échec ou jamais créée sont supprimés ; nouvelle commande `genea media-gc [--apply]` pour les fichiers orphelins.
- Propositions : un identifiant de personne ou de source inexistant est refusé à la création ; seuls les acteurs `user`, `web:*`, `ai:*` et `extension:*` peuvent proposer.
- Arbre : unions et fratries suivies sur un seul pas (`depth` borne la filiation) ; détail d'une personne et chronologie exposent leurs totaux et les participants masqués.
- Imports : `import gedcom --dry-run --skip-existing` annonce ce que l'import écrirait réellement ; l'aperçu JSON n'exige plus les octets d'un média qui sera ignoré.
- Export GEDCOM : citations de relation écrites sur la famille qui porte la relation (ou signalées), index pour un export linéaire.
- IA : résultats d'outils raccourcis pour tenir dans la fenêtre de contexte, reprise bornée sur 429/502/503/504 et connexion refusée, statut de toutes les propositions actualisé dans l'historique, résultat d'outil réduit à `summary` et `data`.
- TUI/CLI : décompte de lignes fidèle au retour à la ligne par mots, échec d'ouverture du navigateur signalé sous macOS/Linux, test `.env` vérifiant l'absence du secret.
- CI : actions épinglées par SHA, archive Zig vérifiée par SHA-256, vérification de la version minimale de Rust (1.89) et tests macOS.

### Modifié

- **Contrats de stockage** : `MediaStore::list_keys` (nouvelle méthode requise), `StoreSnapshot.media_links`, `EventFilter.kind` typé (`EventKind`), `PageRequest` à champs privés (`limit()`/`offset()`).
- **Identifiants GEDCOM dérivés** : `gedcom-<xref>-<BALISE>-<n>`, `gedcom-r-<personne>-<personne>-<nature>` et `gedcom-a-<sujet>-<source>` remplacent `gedcom-e<n>`/`gedcom-r<n>`/`gedcom-a<n>`. Une base importée avec l'ancien schéma ne reconnaît pas les nouveaux identifiants : y réimporter le même fichier avec `--skip-existing` recréerait événements, relations et citations.
- Nouveau statut de proposition `applying` (transitoire).
- `ProposalView.mutation` devient optionnel dans l'API (`null` pour un contenu illisible).
- L'export GEDCOM émet désormais un avertissement pour les médias et les événements qu'il ne peut pas écrire.

### Ajouté

- Édition proposée puis confirmée pour personnes, événements, relations, sources, assertions et métadonnées de médias, avec révisions optimistes.
- Corbeille restaurable pour les six types d'entités, migration SQLite v2, motif d'archivage, audit et filtrage de l'espace de travail actif.
- Purge définitive séparée : confirmation textuelle `PURGER`, révision exacte, blocage des dépendances, retrait transactionnel des liens de médias et suppression conditionnelle des octets non partagés.
- Interface web d'édition, d'archivage, de restauration et de purge, toujours soumise à acceptation humaine.
- Import/export JSON versionné et portable, avec restauration des médias en base64, validation préalable, dry-run et import atomique.
- Import GEDCOM borné avec erreurs localisées et tests de fichiers malformés.
- Téléversement web de médias en zone intermédiaire, acceptation humaine avant métadonnées et vérification d'empreinte.
- Reprise des conversations persistées dans l'interface web.
- Commandes de restauration de sauvegarde et de support bundle expurgé.
- Politique de sécurité publique et signalement privé via GitHub Security Advisories.
- Automatisation de release multiplateforme par tags et contrôles supply-chain.
- Diagnostic réel du fournisseur IA : `genea ai status` et `genea doctor` vérifient la connectivité `/models` et la présence du modèle configuré.
- Sonde `genea ai probe` vérifiant que le modèle produit un appel d'outil structuré, pas seulement du texte plausibel.
- Documentation explicite Gemma4/Phi4-mini/Ollama, y compris la distinction entre modèle local externe et IA embarquée et la nécessité de valider l'appel d'outils par sonde.
- Profils IA prêts à l'emploi : `config/ollama-local.toml` pour Gemma4 local via Ollama et `config/mistral-cloud.toml` pour Mistral cloud, le choix restant explicitement à l'utilisateur.
- Chargement automatique d'un `.env` local par la CLI pour les clés d'API, sans remplacer les variables d'environnement déjà définies.

### Corrigé

- Le prompt système de l'orchestrateur est réellement injecté au début de chaque tour de modèle ; les règles de prudence et d'usage des outils ne sont plus seulement déclarées dans le code sans être transmises.

### Modifié

- Les suppressions ordinaires deviennent un archivage restaurable plutôt qu'une suppression physique immédiate.
- Les exports JSON portables conservent la corbeille pour permettre restauration et audit ; l'export GEDCOM est limité à l'espace de travail actif.
- Les recherches, listes et vues de détail masquent les entités archivées et les dépendances impossibles à interpréter.
- L'URL publique réelle du dépôt GitHub est renseignée dans les métadonnées Cargo.

### Sécurité

- Limites explicites de taille des requêtes web et limitation locale de débit pour les écritures et le chat.
- Renforcement documenté du modèle loopback, des en-têtes de sécurité, de la validation `Host`/`Origin` et du jeton d'écriture.
- Documentation du contraste local/cloud : HTTPS protège le transport vers Mistral mais ne rend pas le traitement privé comme un modèle servi sur `127.0.0.1`.
