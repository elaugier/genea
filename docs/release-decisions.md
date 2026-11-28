# Décisions de diffusion publique

Ces décisions fixent le périmètre initial de diffusion. Elles peuvent être
revisitées par un nouvel ADR, mais ne doivent pas être contournées
accidentellement par l'implémentation.

## D1 — Signature Windows

La première beta technique peut être publiée sans signature Authenticode, avec
checksums SHA-256 et notes expliquant l'avertissement SmartScreen. La chaîne de
release doit être structurée pour ajouter la signature ultérieurement. Une
solution compatible open source, par exemple SignPath, est préférée à l'achat
immédiat d'un certificat.

## D2 — macOS

macOS est une plateforme expérimentale tant que l'application n'est pas signée
avec un certificat Developer ID et notarisée par Apple. Les artefacts macOS
peuvent être produits par CI, mais la documentation doit indiquer clairement
cette limite. Une distribution macOS grand public nécessite un compte Apple
Developer et la notarisation.

## D3 — Extensions

Les extensions externes sont expérimentales et désactivées par défaut. Elles ne
font pas partie du chemin utilisateur grand public. Leur exécution exige une
action explicite et informée. Un bac à sable système pourra être conçu plus tard
avant toute promotion en fonctionnalité stable.

## D4 — Chiffrement au repos

La première beta ne chiffre pas la base SQLite. La documentation utilisateur
recommande le chiffrement de disque du système (BitLocker, FileVault ou LUKS).
SQLCipher ou une solution équivalente doit être prototypée avant toute promesse
de chiffrement applicatif. Le chiffrement applicatif, s'il est retenu, sera
d'abord optionnel et ne deviendra éventuellement par défaut qu'après des tests
solides de migration et de récupération.

## D5 — Suppression et archivage

Le produit doit privilégier une corbeille ou un archivage restaurables plutôt
qu'une suppression définitive immédiate. La purge définitive est une action
séparée, explicite et confirmée. La documentation doit rappeler que les copies
présentes dans d'anciennes sauvegardes ne sont pas effacées par une purge.

## D6 — Documentation utilisateur

La documentation utilisateur vit dans le dépôt, séparée de la documentation
développeur. GitHub Pages est la cible privilégiée pour la publication web
ultérieure. L'application doit conserver une aide courte disponible hors ligne.
