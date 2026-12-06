# 09 — Synthèse sécurité

Cette note confronte le modèle de menace de `docs/security.md` au code réel.
Elle ne répète pas les constats détaillés : chaque entrée renvoie au document de
zone.

## Garanties annoncées, état réel

| Garantie de `docs/security.md` / ADR | État | Référence |
| --- | --- | --- |
| Le serveur refuse toute adresse non loopback, avant `bind` | **Tenu** | vérifié : `genea-web/src/lib.rs:185-189` |
| `Host` et `Origin` loopback obligatoires (anti DNS rebinding) | **Tenu sur `Host`**, `Origin` échoue ouvert sur une valeur illisible | WE-9 |
| CSP, `nosniff`, `X-Frame-Options`, `Referrer-Policy`, `no-store` sur **toutes** les réponses | **Partiellement** : absents des 403 du garde local | WE-12, AR-5 |
| Aucune route n'applique de mutation directement (ADR 0007) | **Non tenu** : les routes de fichiers appliquent GEDCOM et sauvegarde | WE-3, AR-5 |
| Jeton d'écriture comparé en temps constant, exigé sur toute mutation | **Tenu** | `genea-web/src/lib.rs:845-853,862-876` |
| Limitation de débit locale (120/min, 12 tours/min) | **Présente**, mais seau unique alimenté par les requêtes refusées | WE-8 |
| L'adaptateur OpenAI n'appelle que l'URL configurée | **Non tenu** : redirections suivies (10 sauts, POST rejoué) | AI-4 |
| La clé d'API n'est jamais journalisée ni transmise | **Tenue pour les logs applicatifs**, mais héritée par les extensions | EN-2, AI-20 |
| Les extensions sont lancées avec `kill_on_drop` et un délai par requête | **Tenu**, mais le timeout désynchronise le flux | EN-5 |
| Écritures de l'IA toujours sous forme de proposition | **Tenu pour les mutations de registre**, contourné pour la purge | AP-4 |
| La purge exige `PURGER`, une révision exacte et un archivage préalable | **Tenue côté service**, pas côté stockage ; et `PURGER` peut venir du payload de la proposition | AP-4, ST-4 |
| Audit écrit dans la même transaction que la mutation | **Tenue** pour les entités ; l'audit du couple proposition/application est en deux commits, l'acteur n'est pas contraint | AP-1, ST-5, AP-16 |
| Aucune injection SQL | **Tenue** : toutes les valeurs en paramètres | points forts ST |
| Aucun chemin fourni par l'utilisateur n'atteint le disque | **Tenue pour les médias** ; le magasin n'est pas la seule écriture (restauration, imports) | ST-9, EN-7 |
| `unsafe` interdit, dépendances verrouillées et auditées | **Tenue** | `Cargo.toml:55-56`, `deny.toml`, CI |

## Constats de sécurité, par gravité

### Élevé

- **SE-1 — Écriture par approbation non atomique** (AP-1, AP-2, ST-1).
  L'application de la mutation précède le changement de statut, et
  `set_proposal_status` n'est pas un compare-and-set. Conséquences : double
  création en cas d'approbation concurrente, ou recréation après un échec de
  statut. C'est le cœur du modèle « jamais appliqué sans confirmation humaine »
  (ADR 0004) : le modèle tient, l'**unicité** de l'application ne tient pas.
- **SE-2 — La purge physique est proposable par le modèle** (AP-4).
  `PurgeEntity` fait partie de `ProposedMutation`, et `confirmation: "PURGER"`
  est un champ du payload. Une suppression irréversible tient donc à un clic
  « Accepter », alors que la documentation décrit une ressaisie humaine.
- **SE-3 — Chaîne de confiance du type de média rompue** (AP-6, WE-2).
  `mime_type` accepté depuis le payload puis servi `inline` depuis l'origine de
  l'application, sans liste blanche et sans confrontation aux octets à
  l'acceptation. C'est un XSS stocké atteignable par approbation d'une
  proposition plausible.
- **SE-4 — `allow_remote_data` contournable par redirection HTTP** (AI-4).
  Le garde d'hôte n'est évalué qu'à la construction du client ; un `307` vers un
  hôte distant rejoue le POST avec les données généalogiques.
- **SE-5 — Frontière d'extension poreuse** (EN-2, EN-3). Environnement complet
  transmis (donc les secrets de fournisseur), et résolution `PATH` permettant à
  un manifeste de faire exécuter un programme arbitraire.
- **SE-6 — Injection de lignes à l'export GEDCOM** (IE-1, DO-13). Un saut de
  ligne dans un champ exporté en une ligne forge un enregistrement : un fichier
  exporté puis partagé peut contenir des données qui n'ont jamais été saisies.

### Moyen

- **SE-7 — `Origin` échoue ouvert, et les refus n'ont pas d'en-têtes de
  sécurité** (WE-9, WE-12). Aucune exploitation navigateur connue aujourd'hui,
  mais la dissymétrie avec `Host` (qui échoue fermé) est le genre de détail qui
  devient exploitable au prochain refactor.
- **SE-8 — Limiteur de débit global** (WE-8) : déni de service local des
  écritures par un processus non authentifié.
- **SE-9 — Audit non contraignant** (ST-5, AP-16) : un lot sans entrée d'audit
  est accepté, l'acteur est une chaîne libre, et l'identité de l'approbateur
  n'apparaît pas dans l'audit des données.
- **SE-10 — Invariants du domaine contournables** (DO-2, DO-3, DO-9) : les
  identifiants et les dates se désérialisent sans validation, et `from_trusted`
  est utilisé sur des xrefs non bornés à une frontière de confiance.
- **SE-11 — Absence de bornes mémoire côté fournisseur** (AI-11) et
  matérialisation complète des corps côté web (WE-20) : un serveur local
  malveillant ou un modèle bavard épuise la mémoire du processus.
- **SE-12 — Imports web hors circuit de propositions** (WE-3) : pas de décision
  traçable, pas de rejet possible, audit à acteur technique seulement.
- **SE-13 — Chaîne d'approvisionnement des releases** (EN-13, EN-14) : Zig
  téléchargé sans vérification d'intégrité, actions épinglées par tag dans un
  job disposant de `contents: write`, checksums non opposables.

### Faible

- Type MIME du magasin validé plus faiblement que le domaine (ST-12),
  `storage_key` non contrainte au domaine (DO-15), identifiants d'outils
  synthétiques réutilisés (AI-15), clé en clair dans `Debug` (AI-20), extension
  d'exemple qui masque une incohérence de dates (EN-20).

## Sur ce qui est assumé et documenté (pas des constats)

`docs/security.md` déclare honnêtement ses limites ; elles sont bien réelles et
acceptables pour un outil local mono-utilisateur, mais elles doivent rester
écrites :

- **Pas d'authentification HTTP, et le jeton d'écriture n'est pas un contrôle
  d'accès** : tout processus du compte peut lire `GET /api/write-token` et
  écrire. C'est cohérent avec le modèle (mono-utilisateur, mono-compte), tant
  que personne ne présente l'outil comme multi-utilisateur.
- **Pas de chiffrement au repos** : base, médias, exports et sauvegardes en
  clair. La purge ne réécrit pas les sauvegardes antérieures — le dit
  explicitement, ce qui est la bonne façon de procéder.
- **Pas de bac à sable pour les extensions approuvées** : désactivées par
  défaut et hors du parcours grand public. Compte tenu de SE-5, cette phrase
  mérite d'être renforcée : tant que l'environnement est hérité et que `PATH`
  est consulté, une extension approuvée doit être traitée comme du code
  arbitraire de pleine confiance, pas comme une extension « permissionnée ».
- **`allow_remote_data` est un consentement global**, sans liste d'hôtes — ce
  que la documentation précise.

## Recommandations transversales

1. **Rendre la décision atomique** (SE-1, SE-2) : c'est le point unique qui
   protège le modèle « proposition + confirmation ». Un CAS sur le statut et
   l'exclusion de `PurgeEntity` du payload IA referment les deux constats les
   plus graves de la revue.
2. **Définir une liste blanche de types servis inline** (SE-3) et revérifier la
   signature binaire à l'acceptation, comme le fait déjà l'upload.
3. **Fermer les sorties réseau et de processus** (SE-4, SE-5) :
   `redirect(Policy::none())`, `.env_clear()`, suppression du repli `PATH`.
4. **Un seul point d'échappement pour les formats texte** (SE-6) : refuser les
   caractères de contrôle au domaine, et traiter `@`/`\n` dans les deux sens.
5. **Rendre l'audit opposable** (SE-9) : un lot mutateur sans audit doit être
   refusé par le stockage, et l'acteur doit être un type fermé.
6. **Aligner la documentation sur le code** (AR-5) : quatre phrases de
   `docs/security.md` et l'ADR 0007 promettent aujourd'hui plus que le code ne
   fait. C'est la correction la moins coûteuse et la plus utile pour un lecteur
   externe.

## Observation locale (hors dépôt)

- `.env` n'est pas suivi par Git (correctement ignoré), mais contient une clé
  d'API au format d'une clé Mistral **en clair**, et `genea.toml` (également
  ignoré) pointe `allow_remote_data = true` vers `192.168.10.191:11434`, un hôte
  du réseau local. Rien de tout cela n'est publié, mais la clé a été affichée
  dans le terminal pendant cette revue : la faire tourner si ce journal de
  session peut être partagé ou synchronisé.
- Aucune donnée généalogique réelle n'est suivie par Git : `export-*.ged`,
  `data/`, `dist/` et `*.db` sont tous ignorés, et le dépôt ne contient que
  121 fichiers suivis.
