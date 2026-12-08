# Mission de portage de l’AI Core

Au démarrage, NexOS inscrit la mission de portage dans l’AI Core. Le message système ChatML la fournit au modèle dès la première conversation. Chargez un modèle NXM compatible ChatML, tel que Qwen2.5, puis indiquez une application et sa révision. La mission couvre progressivement les applications Linux dont les sources, les licences et les dépendances permettent un portage.

Pour chaque application, le résultat attendu est une proposition reproductible avec référence amont, licence, dépendances, API NexOS manquantes, patch et commandes de test. Vérifiez le binaire AArch64 sur NexOS avant de déclarer le port compatible. Ce document est le point d’entrée pour déposer ces propositions dans GitHub après revue. Le runtime produit du texte. Les opérations GitHub, les compilations et la publication passent par les outils de développement d’un mainteneur.

Un binaire Linux AArch64 suppose notamment l’ABI Linux et, selon l’application, libc, les threads, les signaux et d’autres services système. NexOS doit fournir les interfaces nécessaires au port ou adapter le code source. Le noyau reste bare-metal.
