# 07 — Entrées : CLI, TUI, extensions, chaîne d'approvisionnement

Périmètre lu : `genea-cli/src/{main.rs (1 922 lignes),config.rs,launch.rs}`,
`genea-cli/tests/cli.rs`, `genea-tui/src/lib.rs` (1 709 lignes),
`genea-extensions/src/{host.rs,manifest.rs,protocol.rs,error.rs,lib.rs}`,
`extensions/examples/lifespan` (source, tests, manifeste), `tests/e2e`,
`scripts/`, `docker/`, `.github/workflows/{ci,release}.yml`, `deny.toml`.

## Ce qui est solide

- **Aucun passage par un shell** pour les processus externes :
  `open_browser` et `ExtensionHost::launch_with_entrypoint` utilisent
  `Command::new(...).arg(...)` (`launch.rs:217-218`, `host.rs:79-84`), ce qui
  exclut l'injection de commande même avec un manifeste hostile.
- **Pas de processus orphelin** : `server.abort()` en `Drop` pour le serveur
  compagnon, `kill_on_drop(true)` + `start_kill()` en `Drop` pour l'extension
  (`launch.rs:92-98`, `host.rs:83,337-343`).
- **Sauvegarde de sécurité avant toute restauration**, refus si elle existe
  déjà, suppression explicite des sidecars WAL/SHM
  (`main.rs:642-654` : « A stale WAL/SHM pair must never be replayed over the
  restored file. »).
- Les URL de la vue compagnon sont encodées et testées, y compris le
  round-trip de `"Éric & Anne #2"` (`launch.rs:105-131,228-245`).
- **Chaîne d'approvisionnement sérieuse** : `deny.toml` refuse les registries
  inconnus, les sources git inconnues, les wildcards et les versions yanked ;
  la CI exécute `cargo audit`, `cargo deny check`, `clippy -D warnings` et
  `cargo fmt --check` (`ci.yml:52-86`).

## Constats

### EN-1 — `genea launch` et les autres sous-commandes ne lisent pas le même `genea.toml`
- Gravité : élevé · Catégorie : correction · Statut : [v]
- Preuve : `crates/genea-cli/src/launch.rs:21-24` contre
  `crates/genea-cli/src/config.rs:143-144`
```rust
let path = match explicit {
    Some(path) => path.to_path_buf(),
    None => data_directory()?.join("genea.toml"),
};
```
```rust
let default = Path::new("genea.toml");
```
- Problème : le chemin d'entrée principal (`genea launch`, la commande que
  `scripts/Ouvrir Genea.cmd` utilise) lit
  `%LOCALAPPDATA%\Genea\genea.toml` (ou `$XDG_DATA_HOME/genea/genea.toml`),
  alors qu'`init`, `doctor`, `tui`, `people`, `serve`, `backup`, `export`
  utilisent `./genea.toml`. Scénario : `genea init --demo` crée `./genea.toml`
  et `./data/genea.db` avec 9 personnes ; `genea launch` crée ensuite en silence
  une configuration dans le dossier de données et affiche une base vide, tandis
  que `genea doctor` décrit l'autre fichier. Le dépôt contient justement un
  `genea.toml` à la racine, qui n'est donc pas celui que `launch` lit.
- Correctif : une seule fonction `default_config_path()` partagée, et affichage
  systématique du chemin réellement chargé.

### EN-2 — Les extensions héritent de tout l'environnement, donc de la clé d'API du modèle
- Gravité : élevé · Catégorie : sécurité · Statut : [v]
- Preuve : `crates/genea-extensions/src/host.rs:79-84`
```rust
let mut child = Command::new(&entrypoint)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true)
    .spawn()?;
```
- Problème : aucune `.env_clear()`, aucune liste d'environnement explicite. La
  clé lue par `build_provider` (`main.rs:492-496`) est une variable
  d'environnement, héritée par l'enfant ; `docs/security.md` présente pourtant
  les permissions déclarées comme la seule voie de transmission de données.
  Une extension approuvée — ou un binaire résolu via `PATH` (EN-3) — lit
  `MISTRAL_API_KEY` dans son propre environnement et peut l'exfiltrer sans
  jamais déclencher `person:read`.
- Correctif : `.env_clear()` puis reconstruction d'un environnement minimal, ou
  liste `env` déclarée au manifeste ; documenter que les secrets ne sont jamais
  transmis.

### EN-3 — Un manifeste peut faire exécuter n'importe quel binaire trouvé dans `PATH`
- Gravité : moyen · Catégorie : sécurité · Statut : [v]
- Preuve : `crates/genea-extensions/src/manifest.rs:166-173`, contre le
  commentaire de `crates/genea-extensions/src/host.rs:6`
```rust
if let Some(path) = std::env::var_os("PATH") {
    for directory in std::env::split_paths(&path) {
        candidates.push(directory.join(&self.entrypoint));
```
- Problème : `entrypoint = "curl"` (nom sans séparateur) passe
  `validate_entrypoint`, est résolu hors du répertoire de l'extension et
  exécuté avec le contexte généalogique sur stdin. Un manifeste « inoffensif »
  devient un lanceur de programme arbitraire, et le commentaire de `host.rs`
  (« may not escape the extension directory ») affirme le contraire de ce que
  fait `manifest.rs`. Le repli `PATH` n'est mentionné que dans
  `docs/extension-protocol.md:50`.
- Correctif : supprimer le repli `PATH` et exiger un chemin relatif existant, ou
  l'autoriser explicitement au manifeste (`entrypoint_source = "path"`) en
  traçant la résolution.

### EN-4 — Le terminal n'est pas restauré sur panique
- Gravité : élevé · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-tui/src/lib.rs:221-237`
```rust
enable_raw_mode()?;
let mut output = stdout();
execute!(output, EnterAlternateScreen, EnableMouseCapture)?;
```
- Problème : le mode raw et l'écran alternatif sont activés avant toute
  opération faillible ; seul le retour nominal les restaure, et aucun
  `set_hook`/`catch_unwind` n'existe dans le workspace. Une panique dans
  `terminal.draw(...)` — ou un `.await` de l'orchestrateur — laisse le shell de
  l'utilisateur en mode raw, inutilisable jusqu'à `reset`. Le chemin d'erreur de
  `Terminal::new` ne quitte pas non plus l'écran alternatif.
- Correctif : une garde RAII (`Drop` = `disable_raw_mode` +
  `LeaveAlternateScreen`) et un hook de panique qui restaure avant d'imprimer.

### EN-5 — Un délai dépassé laisse l'enfant vivant et désynchronise le flux JSON-RPC
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-extensions/src/host.rs:255-262,278`
```rust
match timeout(duration, self.request_inner(method, params)).await {
    Ok(result) => result,
    Err(_) => Err(ExtensionError::Timeout(format!(
```
- Problème : sur expiration, ni le processus n'est tué ni l'hôte marqué
  irrécupérable ; `request_inner` est annulé pendant
  `self.stdout.read_line(&mut line)`, ce qui jette les octets déjà consommés du
  `BufReader`. La requête suivante lit un flux tronqué ou attend une réponse
  tardive ignorée par le test d'identifiant (`:292`) : une extension qui répond
  en 11 s fait échouer `initialize` puis tous les appels suivants.
- Correctif : sur `Timeout`, `start_kill()` + hôte `poisoned`, ou un décodeur de
  trames dont le buffer survit à l'annulation.

### EN-6 — La TUI résout un nom ambigu en silence, contrairement à la CLI
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-tui/src/lib.rs:587-591` et
  `crates/genea-application/src/service.rs:365-368`
```rust
match self.application.find_person_by_name(query).await {
    Ok(Some(person)) => Ok(person),
    Ok(None) => Err(format!("Aucune personne ne correspond à « {query} ».")),
```
- Problème : `find_person_by_name` renvoie le premier des 10 résultats de
  recherche (AP-17). `/relation`, `/evenement`, `/voir`, `/medias` désignent
  donc silencieusement une personne arbitraire : avec deux « Jean Martin », la
  relation est écrite sur le mauvais individu. La CLI refuse explicitement
  l'ambiguïté (`main.rs:1697-1703`).
- Correctif : réutiliser la logique de la CLI (0 → erreur, 1 → ok, > 1 → liste
  des candidats).

### EN-7 — `genea restore` écrase la base en place et compare des chemins non canonisés
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-cli/src/main.rs:614,646-655`
```rust
if source == target {
```
```rust
std::fs::copy(source, &target).with_context(|| {
```
- Problème : `source == target` compare des `PathBuf` bruts, donc
  `./data/genea.db` contre `data/genea.db` (ou relatif contre absolu) contourne
  le garde-fou et la base ouverte est écrasée par elle-même. `fs::copy` tronque
  puis réécrit en place : une coupure laisse une base tronquée après que les
  sidecars ont déjà été supprimés (`:646-654`). Enfin `validate_restore_source`
  copie la source dans un temporaire (`:582-587`) puis `cmd_restore` recopie la
  source elle-même : le fichier validé et le fichier restauré peuvent différer
  (TOCTOU).
- Correctif : comparer via `canonicalize` (ou l'inode), copier vers
  `target.tmp` puis `rename` atomique, et restaurer **le** fichier validé.

### EN-8 — Un `.env` invalide bloque toutes les sous-commandes, sans contrôle de permissions
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-cli/src/main.rs:352-355`
```rust
if Path::new(".env").is_file() {
    dotenvy::from_path(".env").context("chargement de .env")?;
}
```
- Problème : toute erreur de `dotenvy` (ligne mal formée, fichier illisible)
  fait échouer **toutes** les commandes avant l'analyse des arguments, y
  compris `genea doctor`, l'outil censé diagnostiquer. Aucune vérification de
  droits n'est faite alors que ce fichier contient des clés d'API : un `.env` en
  mode 0644 est accepté silencieusement.
- Correctif : traiter l'échec `.env` comme un avertissement sauf pour les
  commandes qui en dépendent, et signaler dans `doctor` un `.env` lisible par
  d'autres utilisateurs.

### EN-9 — `genea ext call` sort avec le code 0 quand l'extension signale une erreur
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-cli/src/main.rs:1489-1498`
```rust
if json_output {
    print_json(&json!({
        "extension": info.extension,
        "tool": args.tool,
        "result": result,
    }))?;
```
- Problème : `ToolCallResult.is_error` n'est jamais consulté. Un script qui
  appelle `genea ext call … --approve` en boucle ne peut pas détecter l'échec.
- Correctif : `bail!` si `is_error`, ou code de sortie dédié, et champ
  `"is_error"` de premier niveau en JSON.

### EN-10 — Une `--nature` mal orthographiée devient « biologique » sans erreur
- Gravité : moyen · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-cli/src/main.rs:1724-1727` (idem `:1739`, `:1752`, et
  `crates/genea-tui/src/lib.rs:1560,1573,1586`)
```rust
"tuteur" | "guardian" => ParentChildKind::Guardian,
"inconnu" | "unknown" => ParentChildKind::Unknown,
_ => ParentChildKind::Biological,
```
- Problème : `--nature adoptiff` crée une filiation **biologique** sans erreur,
  alors qu'un `--kind` invalide est bien refusé (`:1755`). L'intégrité d'une
  donnée généalogique dépend donc d'une faute de frappe non signalée.
- Correctif : erreur listant les valeurs acceptées, comportement déjà adopté
  pour `--kind`.

### EN-11 — L'approbation d'extension est un simple drapeau, jamais enregistrée
- Gravité : moyen · Catégorie : sécurité · Statut : [r]
- Preuve : `crates/genea-cli/src/main.rs:1445-1460`
```rust
let mut host = ExtensionHost::launch_with_entrypoint(
    manifest,
    TrustDecision::Approved,
```
- Problème : `TrustDecision::Approved` est passé en dur dès que `--approve` est
  présent ; aucune empreinte du manifeste ni du binaire n'est mémorisée, donc
  l'approbation ne distingue ni deux versions ni deux contenus. Comme
  `--entrypoint` accepte n'importe quel chemin (`host.rs:346-366`), un manifeste
  portant un `id` connu et des permissions anodines peut exécuter n'importe quel
  binaire en une commande — alors que le message de refus suggère un examen du
  manifeste.
- Correctif : persister l'approbation (SHA-256 du manifeste + du binaire),
  refuser une empreinte différente, et réserver `--entrypoint` aux builds de
  développement.

### EN-12 — Le test `.env` de la CLI n'observe rien de ce qu'il annonce
- Gravité : moyen · Catégorie : tests · Statut : [r]
- Preuve : `crates/genea-cli/tests/cli.rs:219-223`
```rust
project.run_ok(&["support-bundle", bundle.to_str().expect("bundle path")]);
assert!(bundle.is_file());
```
- Problème : le test s'appelle
  `dotenv_in_project_directory_can_supply_api_key_variable` mais n'assert que
  l'existence du fichier de sortie. Si `dotenvy` était retiré, ou si la clé
  venait d'ailleurs, le test passerait encore. Rien ne vérifie non plus que la
  valeur secrète est absente du bundle.
- Correctif : asserter `ai_config.api_key_env`, vérifier l'absence de la valeur
  secrète dans la sortie, et un second test sans `.env` où la commande échoue.

### EN-13 — Le Dockerfile de release télécharge et exécute Zig sans vérifier son intégrité
- Gravité : moyen · Catégorie : sécurité · Statut : [r]
- Preuve : `docker/Dockerfile.release:48-52`
```dockerfile
curl -fsSL "https://ziglang.org/download/0.17.1/zig-${zarch}-linux-0.17.1.tar.xz" \
  -o /tmp/zig.tar.xz; \
tar -xJf /tmp/zig.tar.xz -C /opt; \
```
- Problème : l'archive n'est ni hachée ni signée, alors que ce binaire sert de
  linker et de compilateur C pour **tous** les artefacts publiés. Une
  compromission amont produit des binaires de release altérés, indétectables :
  seuls les checksums des archives produites sont ensuite générés.
- Correctif : épingler et vérifier le SHA-256 officiel avant extraction.

### EN-14 — Les actions tierces de la publication sont référencées par tag mutable, sans provenance
- Gravité : moyen · Catégorie : sécurité · Statut : [r]
- Preuve : `.github/workflows/release.yml:189` (également `:27,49,86,98,104,107,165,182`)
```yaml
uses: softprops/action-gh-release@v3.0.5
```
- Problème : le job `publish` a `contents: write` (`:178-179`) et exécute des
  actions épinglées par tag, non par digest : un tag déplacé côté amont permet
  d'écrire dans la release avec le `GITHUB_TOKEN`, sans modification du dépôt.
  Aucune attestation de provenance n'est produite et les `.sha256` sont publiés
  dans la même release non signée, donc non opposables.
- Correctif : épingler chaque action par SHA, générer une attestation de
  provenance, signer les checksums.

### EN-15 — `open_browser` ne peut jamais signaler un échec et laisse l'enfant non récolté
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-cli/src/launch.rs:217-223`
```rust
std::process::Command::new(program)
    .arg(url)
    ...
    .spawn()?;
```
- Problème : `spawn()` sans `wait()` ne renvoie que le succès du fork/exec ;
  sous Windows `explorer.exe` rend la main immédiatement même si aucune fenêtre
  ne s'ouvre, et ailleurs le fils n'est jamais récolté. Le message de repli
  « Ouvrez {url} dans votre navigateur » (`:60-64,192-196`) ne s'affiche donc
  quasiment jamais à bon escient.
- Correctif : attendre le statut avec un court timeout sur macOS/Linux et
  propager l'échec.

### EN-16 — Le calcul de défilement de la TUI sous-estime les lignes
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-tui/src/lib.rs:1199-1215`
```rust
/// `Paragraph::line_count` is unstable in Ratatui 0.29, so the TUI uses a
/// conservative character-width estimate ...
let rows = if line_width == 0 { 1 } else { line_width.div_ceil(width) };
```
- Problème : c'est une borne **inférieure** du nombre de lignes produites par
  `Wrap { trim: false }` (le retour à la ligne par mots ajoute des lignes), donc
  `max_scroll` est trop petit et la fin d'un long message reste invisible. Le
  commentaire cite Ratatui 0.29 alors que le workspace utilise 0.30.2, où
  `Paragraph::line_count` est disponible.
- Correctif : `line_count(width)` ou une surestimation.

### EN-17 — `/source` à plusieurs mots interprète le deuxième mot comme type
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-tui/src/lib.rs:905-908`
```rust
let (title, kind) = if args.len() >= 2 {
    (&args[0], Some(args[1].as_str()))
```
- Problème : `/source Acte de naissance` prend `Acte` comme titre et `de` comme
  type, donc échoue avec « type de source inconnu : de ». L'aide annonce
  `/source <titre> [type]` sans mentionner que `split_words` exige des
  guillemets.
- Correctif : documenter le quoting et ne prendre le dernier argument comme type
  que s'il correspond à un type connu.

### EN-18 — Un test e2e laisse ses bases temporaires sur disque
- Gravité : faible · Catégorie : tests · Statut : [r]
- Preuve : `tests/e2e/tests/gedcom_roundtrip.rs:114`
```rust
let _ = directory.keep();
```
- Problème : `TempDir::keep()` désactive le nettoyage : chaque exécution de la
  suite laisse un répertoire avec bases et médias, alors que tous les autres
  tests libèrent leurs fichiers. Le `let _ =` ressemble à un reste de débogage.
- Correctif : supprimer la ligne, ou documenter la raison de la conservation.

### EN-19 — Un manifeste ignore silencieusement les clés inconnues
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `crates/genea-extensions/src/manifest.rs:83-86`
```rust
#[derive(Debug, Deserialize)]
struct RawExtension {
    id: String,
    name: String,
```
- Problème : sans `deny_unknown_fields`, une faute de frappe comme
  `permission = ["person:read"]` (au lieu de `permissions`) est ignorée et
  l'extension se charge avec zéro permission ; l'échec n'apparaît qu'à l'appel,
  sous forme de `PermissionDenied`. Asymétrie déroutante, puisque
  `Permission::parse` rejette déjà strictement les permissions inconnues.
- Correctif : `deny_unknown_fields` sur les structures brutes.

### EN-20 — L'exemple `lifespan` présente un décès antérieur à la naissance comme un âge valide
- Gravité : faible · Catégorie : correction · Statut : [r]
- Preuve : `extensions/examples/lifespan/src/lib.rs:292-301`
```rust
years.max(0)
```
- Problème : avec `birth = 1950`, `death = 1900`, l'extension renvoie
  `status: "ok"`, `age_years: 0` et un `age_days` négatif — un résultat présenté
  comme fiable pour une donnée impossible. Aucun statut `inconsistent`.
- Correctif : détecter `death < birth` et renvoyer une erreur explicite.

## Renvois

Deux constats de cette zone sont traités ailleurs pour ne pas les dupliquer :
`genea-extensions` tire des dépendances inutilisées (**AR-7**), et la MSRV
annoncée n'est jamais compilée alors que macOS est distribué sans test
(**AR-8**).

## Couverture de tests de cette zone

- **Aucun test du délai d'expiration d'une extension** (EN-5) : la mécanique
  existe (`host.rs:26,255-262`) et n'est jamais exercée.
- **Aucun test d'une extension émettant du JSON malformé, une ligne géante ou un
  identifiant erroné** : seules trois doublures (protocole incompatible,
  identité divergente, sortie immédiate) existent ; la branche « réponse JSON
  invalide » (`host.rs:285-288`) et la boucle d'ignorance (`:292-297`) ne sont
  pas couvertes.
- **Aucun test que l'enfant est tué au `Drop`** : les tests font `drop(host)`
  sans vérifier l'absence du PID, alors que `host.pid()` existe.
- **Aucun test de `Tui::run()`** : le mode raw, la restauration d'écran et
  `wrapped_line_count` (EN-4, EN-16) ne sont pas couverts.
- **Aucun test du chemin d'approbation abouti** : le test s'arrête au refus ;
  `--entrypoint`, `--input` invalide et `is_error` (EN-9) ne sont jamais testés.
- **Aucun test des cas d'échec de `restore`** : ni source inexistante, ni
  fichier non-SQLite, ni collision de chemins (EN-7).
- **Aucun test de `launch`/`serve`** : le refus d'une adresse non loopback, le
  lancement du navigateur (EN-15) et le serveur compagnon ne sont couverts par
  aucun test — alors que EN-1 concerne précisément ce chemin.
- **Le générateur de SBOM n'est jamais validé** : `scripts/generate-sbom.py`
  n'est invoqué que dans `release.yml`, jamais en CI, et son `serialNumber` est
  constant.
