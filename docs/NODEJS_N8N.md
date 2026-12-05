# Portage de Node.js et n8n sur NexOS

Le noyau AArch64 exécute un programme EL0 compilé avec l’ABI NexOS. Les appels exposés couvrent notamment FAT/VFS, mémoire virtuelle, threads, IPC, DNS et service control. Le programme d’amorçage est compilé avec `-ffreestanding -nostdlib`. La pile réseau du noyau sert déjà certains services internes, tandis que l’ABI EL0 actuelle ne fournit ni interface sockets POSIX générale ni chargeur ELF générique avec liaison dynamique.

Les binaires officiels Node.js 24 GNU/Linux arm64 ciblent le noyau Linux 4.18 ou ultérieur et glibc 2.28 ou ultérieure. Le format ELF et l’architecture AArch64 seuls ne satisfont pas ces dépendances. Un port natif doit partir des sources, avec une libc adaptée, une ABI processus, threads et TLS de thread, un backend libuv et un port V8. Il doit couvrir signaux, horloges, entropie, sockets, fichiers, mémoire et transitions RW vers RX documentées. Les images n8n de Docker dépendent d’un environnement de conteneurs Linux et de ses mécanismes de namespaces et cgroups. [Plateformes Node.js 24](https://github.com/nodejs/node/blob/v24.x/BUILDING.md) · [Exécution de conteneurs Docker](https://docs.docker.com/engine/containers/run/)

La documentation npm de n8n demande Node.js 20.19 à 24.x. Il faut vérifier cette plage pour la version n8n choisie, ainsi que l’ensemble des modules natifs du graphe npm. Le service utilise le port 5678. SQLite est l’option par défaut, PostgreSQL est pris en charge, et le répertoire de données doit conserver la clé de chiffrement, les journaux et la configuration. SQLite nécessite des garanties de verrouillage et de synchronisation durables éprouvées sur le stockage cible. [Installation npm](https://docs.n8n.io/hosting/installation/npm/) · [Données persistantes n8n](https://docs.n8n.io/hosting/installation/docker/)

## Critères de qualification après le premier démarrage physique

1. Stabiliser le chargement et l’isolation des applications EL0. Tester threads, mémoire, sockets, résolution DNS et stockage durable sous charge.
2. Construire Node.js pour la cible NexOS depuis une version publiée dont la signature et l’intégrité sont vérifiées. Exécuter les tests libuv et Node.js, puis valider le chargement des modules natifs utilisés par n8n.
3. Construire un paquet n8n avec une version et un graphe de dépendances épinglés. L’installation doit vérifier la provenance et l’intégrité, allouer une identité de service dédiée et préparer une mise à jour réversible.
4. Redémarrer le service et la machine pour vérifier workflows, identifiants chiffrés et journaux. Tester son accès authentifié sur le LAN et les restrictions d’accès depuis les autres réseaux.
5. Connecter l’AI Core aux opérations natives de téléchargement, installation, configuration et suivi une fois ces primitives qualifiées. Les changements de version, permissions et exposition réseau doivent passer par l’autorisation prévue par le système.

Le portage, l’installation autonome et l’exposition de n8n restent à réaliser après la validation du noyau et du matériel.
