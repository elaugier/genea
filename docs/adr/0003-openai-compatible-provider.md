# ADR 0003 — Adaptateur compatible OpenAI, pas de moteur GGUF intégré

- Statut : accepté
- Date : 2026-11-11

## Contexte

L'application doit fonctionner hors ligne, sans GPU obligatoire, et rester
utilisable sans modèle. Deux approches étaient possibles :

1. intégrer llama.cpp via des bindings natifs et charger directement un GGUF ;
2. parler à un serveur d'inférence local ou distant via une API HTTP.

L'intégration native ajoute une chaîne de compilation C/C++, des bibliothèques
spécifiques à la plateforme, une gestion de modèles et de GPU, et des risques
de sécurité mémoire. Elle rend aussi le build plus difficile sur les plateformes
où `clang` ou les outils natifs manquent. L'environnement de développement
actuel (Windows aarch64 MSVC) illustre cette friction.

## Décision

Ne pas embarquer de moteur d'inférence. Fournir :

- `genea-ai-api` : contrat indépendant du transport ;
- `genea-ai-fake` : moteur de règles déterministe, hors ligne, pour les tests
  et la démonstration ;
- `genea-ai-openai` : adaptateur HTTP pour `POST /chat/completions`, compatible
  avec `llama-server` de llama.cpp, l'API `/v1` d'Ollama et les services
  compatibles OpenAI.

L'adaptateur :

- valide le schéma de l'URL (`http`/`https`) ;
- refuse un hôte non loopback sauf si `allow_remote_data = true` ;
- déclare ses capacités de manière explicite ;
- refuse les outils, formats structurés ou pièces jointes non déclarés ;
- n'active pas le streaming dans cette version (`streaming = false`).

## Conséquences

Positives :

- build Rust sans dépendance native lourde ni GPU ;
- choix du serveur et du modèle laissé à l'utilisateur ;
- fonctionne avec des outils existants et bien documentés ;
- le fournisseur `fake` garantit un mode entièrement hors ligne ;
- frontière réseau explicite et testable.

Négatives :

- un serveur d'inférence doit être installé et lancé séparément ;
- pas de streaming dans l'adaptateur actuel ;
- les capacités dépendent du serveur et du modèle choisis ;
- la latence et la disponibilité ne sont pas contrôlées par l'application.

## Alternatives écartées

- **Bindings llama.cpp** : performant et autonome, mais build natif fragile,
  surface de sécurité plus large et maintenance importante.
- **SDK propriétaire unique** : verrouille l'application et complique le
  fonctionnement local.
- **Aucun fournisseur réel** : insuffisant pour valider un parcours
  conversationnel réaliste.
