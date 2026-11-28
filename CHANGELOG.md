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

### Modifié

- Les suppressions ordinaires deviennent un archivage restaurable plutôt qu'une suppression physique immédiate.
- Les exports JSON portables conservent la corbeille pour permettre restauration et audit ; l'export GEDCOM est limité à l'espace de travail actif.
- Les recherches, listes et vues de détail masquent les entités archivées et les dépendances impossibles à interpréter.
- L'URL publique réelle du dépôt GitHub est renseignée dans les métadonnées Cargo.

### Sécurité

- Limites explicites de taille des requêtes web et limitation locale de débit pour les écritures et le chat.
- Renforcement documenté du modèle loopback, des en-têtes de sécurité, de la validation `Host`/`Origin` et du jeton d'écriture.
