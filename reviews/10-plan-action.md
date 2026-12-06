# 10 — Plan d'action

Les lots sont ordonnés par rapport risque/coût. Chaque ligne renvoie au constat
détaillé ; l'identifiant de zone indique où lire la preuve.

## Lot 0 — À traiter avant toute publication ou diffusion élargie

Sept correctifs, tous de faible ampleur, qui referment les garanties annoncées.

| # | Correctif | Constats |
| --- | --- | --- |
| 1 | `set_proposal_status(id, expected_status, new_status, at)` avec `WHERE id = ?1 AND status = ?2`, `Conflict` si 0 ligne, et **transition avant** la mutation | AP-1, AP-2, ST-1 |
| 2 | Retirer `PurgeEntity` de `ProposedMutation::apply_mutation` ; exiger `confirmation` d'un appelant humain | AP-4 |
| 3 | Supprimer les `#[serde(default)]` sur `place`, `description`, `participants`, `notes` des formes web d'`update_*` | WE-1 |
| 4 | Liste blanche des types servis `inline`, `attachment` pour le reste, et contrôle de signature à l'acceptation d'un média | WE-2, AP-6 |
| 5 | `.redirect(reqwest::redirect::Policy::none())` sur le client fournisseur | AI-4 |
| 6 | `.env_clear()` + environnement minimal pour les extensions ; suppression du repli `PATH` (ou opt-in explicite au manifeste) | EN-2, EN-3 |
| 7 | Échappement bidirectionnel GEDCOM : refuser `\n`/`\r`/`\0` au domaine, remplacer par espace à l'export, dé-échapper `@@` à l'import | IE-1, IE-2, DO-13 |

À quoi s'ajoute, sans code : **aligner quatre phrases de `docs/security.md` et
l'ADR 0007 sur le comportement réel** (AR-5). Une documentation de sécurité qui
promet plus que le code est un risque en soi, et c'est la correction la moins
coûteuse du lot.

## Lot 1 — Correction de données et d'exploitation

| # | Correctif | Constats |
| --- | --- | --- |
| 8 | Un seul `default_config_path()` partagé par `launch` et les autres sous-commandes, et affichage du fichier chargé | EN-1 |
| 9 | Garde RAII du terminal + hook de panique (`disable_raw_mode`, `LeaveAlternateScreen`) | EN-4 |
| 10 | Une `GenealogicalDate::validate()` unique appelée par `Event`, `Relationship` et les commandes ; champs privés + `serde(try_from)` | DO-1, DO-2, DO-7, DO-9 |
| 11 | Retourner `Err` si un `StreamEvent::Error` précède `Completed` ; ne plus fabriquer « Aucune réponse générée. » | AI-1 |
| 12 | Écrire message assistant + résultats d'outils en une transaction ; découper l'historique sur une frontière de tour | AI-2, AI-3 |
| 13 | Identifier les événements GEDCOM par leur enregistrement porteur (`gedcom-<xref>-e<n>`), et signaler les collisions | IE-3 |
| 14 | Distinguer erreurs transitoires et définitives dans `accept_proposal` | AP-3 |
| 15 | Inscrire les imports de fichiers web dans le circuit de propositions, ou documenter l'exception dans l'ADR 0007 | WE-3 |

## Lot 2 — Robustesse et cohérence (par zone)

**Domaine** — synonymes de `Sex` et `strip_prefix` (DO-4, DO-6), année à deux
chiffres (DO-5), `?` sur intervalle (DO-10), participants surnuméraires (DO-11),
`sort_key` qualifié (DO-8), `storage_key` contrainte (DO-15), `u64` pour
`revision` (DO-14).

**Application** — valider la mutation dans `propose` (AP-5), payload illisible
toléré (AP-7), lectures par lot pour l'arbre (AP-8), `depth` latéral (AP-9),
arêtes orphelines (AP-10), troncature signalée (AP-11), tri de la chronologie
côté dépôt (AP-12), participants masqués (AP-13), filtre d'archivage dans
l'import JSON (AP-14), purge ciblée (AP-15), acteur d'audit (AP-16),
`find_person_by_name` non ambigu (AP-17), restauration de la normalisation
(AP-18), horloge de la démonstration (AP-19), règle `skip_existing` unique
(AP-20), `user_message` (AP-22).

**Stockage** — `media_links` dans `StoreSnapshot` (ST-2), instantané
transactionnel (ST-3), purge conditionnée à l'archivage (ST-4), audit obligatoire
(ST-5), `ESCAPE` dans les filtres (ST-6), colonnes dérivées de `update_media`
(ST-7), `append_message` transactionnel (ST-8), ref-count des médias (ST-9),
énumération des médias (ST-10), `fsync` (ST-11), MIME du magasin (ST-12),
`reindex()` (ST-13), FK `proposals.conversation_id` (ST-14), WAL vérifié et
checkpoint (ST-15), mutex empoisonné (ST-16), conversions non saturantes
(ST-17), `EventFilter::kind` typé (ST-18), `stats()` sur base vierge (ST-19),
`PageRequest` fermé (ST-20), `is_empty()` et link/unlink (ST-21), chemin de
sauvegarde (ST-22), migration atomique (ST-23), `normalize` complet (ST-24).

**IA** — budget de contexte (AI-5), timeout de flux (AI-6), reprise sur 429/5xx
(AI-7), désérialisation silencieuse (AI-8), délimitation des données non fiables
(AI-9), réassemblage des tool calls (AI-10), bornes mémoire (AI-11), `confidence`
non coercée (AI-12), `url` validée (AI-13), verrou par conversation (AI-14),
identifiants uniques (AI-15), statut de toutes les propositions (AI-16), payload
minimal (AI-17), `ChatMessage` typé (AI-18), schéma `event.create` (AI-19),
`Debug` masqué (AI-20), fournisseur factice (AI-21).

**Web** — tâche de chat annulable (WE-4), blob sur chemin d'erreur (WE-5),
autorité d'écoute réelle (WE-6), `offset` transmis (WE-7), limiteur par route
(WE-8), `Origin` fail-closed (WE-9), parseur d'autorité strict (WE-10), erreurs
de chat non 200 (WE-11), en-têtes sur 403 (WE-12), message d'erreur réel (WE-13),
libellé `create_media` (WE-14), helper de libellé (WE-15), `dataset.id` (WE-16),
résolution d'identifiant (WE-17), limites de repli (WE-18), backoff WebSocket
(WE-19), copies mémoire (WE-20), interaction des `DefaultBodyLimit` (WE-21).

**Entrées** — timeout d'extension (EN-5), ambiguïté dans la TUI (EN-6),
restauration atomique (EN-7), `.env` non bloquant (EN-8), code de sortie
`ext call` (EN-9), `--nature` strict (EN-10), approbation persistée (EN-11),
Zig vérifié (EN-13), actions épinglées par SHA (EN-14), `open_browser` (EN-15),
défilement TUI (EN-16), `/source` (EN-17), `keep()` du test e2e (EN-18),
`deny_unknown_fields` (EN-19), exemple `lifespan` (EN-20).

**Import/export** — `CONT`/`CONC` (IE-4), xrefs `FAM` (IE-5), doublons d'xref
(IE-6), `resolve_person` en O(1) (IE-7), déduplication des couples (IE-8),
avertissements pour les pertes (IE-9, IE-10, IE-16, IE-17), `place_of` (IE-11),
fichier JSON vide (IE-12), cohérence `--dry-run` (IE-13, IE-14), citations de
famille (IE-15), `unreachable!` (IE-19), index d'export (IE-20).

## Lot 3 — Dette d'architecture

| Dette | Constat |
| --- | --- |
| `EntityEnvelope` unique au lieu de six copies | AR-1 |
| Une taxonomie d'entités au lieu de quatre | AR-2 |
| Fermer `Application::repository()`/`media_store()` | AR-3 |
| `UiEvent` typé par intention | AR-4 |
| Dépendances de `genea-extensions` réduites | AR-7 |
| MSRV compilée, macOS testé | AR-8 |
| Budget de contexte par tokens (croise AR-6/AI-5) | AR-6 |

## Tests à ajouter en priorité

Cinq tests couvriraient l'essentiel des constats les plus graves, pour un coût
modeste :

1. **Acceptation concurrente d'une proposition** (deux tâches, même id) →
   exactement une mutation, un `Conflict` (AP-1, AP-2, ST-1).
2. **Proposition `PurgeEntity`** acceptée par le circuit normal → refus (AP-4).
3. **`update_event` sans `place`/`participants`** → 400, et si le corps les
   omet volontairement, l'événement d'origine est intact (WE-1).
4. **Média `mime_type: "text/html"` sur des octets HTML** → proposition refusée
   à l'acceptation, ou servie en `attachment` (WE-2, AP-6).
5. **Round-trip GEDCOM avec `@` et une note multi-lignes** → contenu identique
   après deux cycles (IE-1, IE-2, IE-4).

À quoi s'ajoutent, par ordre de rendement :

- un test unitaire de `/api/media/propose` à 1 Mio, pour trancher WE-21 ;
- un test des en-têtes de sécurité sur une réponse 403 (WE-12) ;
- un test de `Origin` **accepté**, jamais couvert aujourd'hui ;
- un test d'historique de 45 messages avec outils (AI-3) ;
- un test de `Relationship::validate` avec `to` invalide (DO-1) ;
- un test de `stats()` sur une base vierge (ST-19) ;
- un test de `--dry-run --skip-existing` qui compare au vrai import (IE-14) ;
- un test de reprise du terminal après panique simulée (EN-4).

## Mesure de l'effort

| Lot | Nature | Ampleur indicative |
| --- | --- | --- |
| 0 | 7 correctifs localisés + documentation | quelques dizaines de lignes par correctif, un jour ou deux |
| 1 | 8 correctifs, dont deux touchent le contrat de stockage | 300 à 600 lignes avec les tests |
| 2 | ~90 correctifs de robustesse | à étaler, un par zone et par PR |
| 3 | refactors structurels | à planifier, hors urgence |

## Ce qui ne demande aucun changement

Pour éviter de « corriger » ce qui va bien : la découpe hexagonale, le
paramétrage intégral du SQL, le garde `Host` fail-closed, la comparaison en
temps constant du jeton, l'absence de `innerHTML` côté client, l'absence de
shell dans le lancement de processus, l'interdiction d'`unsafe`, la CI
(`audit`, `deny`, `clippy -D warnings`, `fmt --check`), et la politique de
divulgation de `SECURITY.md`. Ces choix sont ce qui rend les constats ci-dessus
corrigeables sans refonte.
