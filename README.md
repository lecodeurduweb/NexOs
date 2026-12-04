# NexOS — OS Serveur ARM64 Headless

**NexOS** est un système d'exploitation serveur indépendant (**bare-metal**, écrit en **Rust `no_std`**, **assembleur AArch64** et userspace **C freestanding EL0**), sans noyau Linux ni runtime tiers :
- **Environnement de validation** : **QEMU `virt`** (`gic-version=2`, CPU `cortex-a72`, SMP 4 cœurs, VirtIO-Blk/Net).
- **Cible matérielle** : **Raspberry Pi 4 Model B — 8 Go RAM** (`BCM2711`, Quad-core Cortex-A72) — artéfacts `kernel8.img` compilés, **NON TESTÉS SUR MATÉRIEL RÉEL**.

## Capacités Réellement Vérifiées (QEMU `virt`)
- **Noyau SMP 4 cœurs AArch64** : transition EL2/EL3 → EL1, réveil des cœurs 1..3 par PSCI, tables de vecteurs `VBAR_EL1` (sauvegarde complète `x0..x30` + NEON `Q0..Q31`), GICv2 + Timer ARM `100 Hz`, MMU 4K `W^X` (`44-bit PA`), allocateur physique + tas `64 Mio`.
- **Ordonnanceur & IPC** : ordonnanceur préemptif multi-cœurs, `WaitQueue`/`Mutex`/`Semaphore`, canaux IPC inter-tâches, `reap_exited()`.
- **Userspace EL0 isolé (`init.bin`, 31 syscalls `0..30`)** : shell UART interactif (`setup`, `users`, `ai`, ...), validation stricte `AT S1E0R/W`, `SYS_MMAP` (`W^X` rejeté), threads EL0, IPC, VFS, réseau et `SYS_SECURITY = 30`.
- **Stockage & Réseau complets** : `BlockCache` LRU write-back, `VirtIO-BLK`, partitionnement MBR/GPT, FAT32 lecture/écriture (`/disk`), `/ram` ; Ethernet/ARP/IPv4/DHCP/ICMP/UDP/DNS/TCP + IPv6 link-local/ICMPv6 + **TLS 1.3** (`X25519` + `ChaCha20-Poly1305` + `Ed25519` avec CSPRNG `VirtioRng` / `RNG200`).
- **Sécurité & Administration Distante (`/`, `/api/v1/*`)** : **zéro mot de passe codé en dur**, provisioning initial UART (`setup`) ou HTTPS (`POST /api/v1/setup` par jeton éphémère CSPRNG), base chiffrée/salée persistante `/disk/NEXUSERS.DB`, `PBKDF2-HMAC-SHA256` (4096 itérations), 4 rôles RBAC, verrouillage `429`, journal d'audit, dashboard SPA HTML (`GET /`) HTTP `:80` & HTTPS TLS 1.3 `:443`.
- **NexOS AI Core natif (`ai_core/` + `neon_gemv.S`)** : moteur Transformer causal Q8_0 en espace noyau `no_std` avec noyaux vectoriels NEON (`fmla`/`sxtl`), format `.nxm` v1 à contrôle d'intégrité CRC-32 (`convert_to_nxm.py`), cache KV, contrôle budget RAM, rejet diagnostique GGUF, exposé via EL0 (`ai`) et `/api/v1/ai/*`.

## Documentation
- [Rapport final (`FINAL_REPORT.md`)](FINAL_REPORT.md)
- [État exact du projet (`STATUS.md`)](STATUS.md)
- [Architecture système (`docs/ARCHITECTURE.md`)](docs/ARCHITECTURE.md)
- [Guide de compilation (`docs/BUILD.md`)](docs/BUILD.md)
- [Installation & déploiement (`docs/INSTALLATION.md`)](docs/INSTALLATION.md)
- [Protocole matériel Pi 4 réel (`docs/HARDWARE_TEST.md`)](docs/HARDWARE_TEST.md)
- [Appels système EL0 `SVC #0` (`docs/SYSTEM_CALLS.md`)](docs/SYSTEM_CALLS.md)
- [Pile réseau & TLS 1.3 (`docs/NETWORK.md`)](docs/NETWORK.md)
- [Sécurité, RBAC & chiffrement (`docs/SECURITY.md`)](docs/SECURITY.md)
- [Conception NexOS AI Core (`docs/AI_CORE_DESIGN.md`)](docs/AI_CORE_DESIGN.md)
- [Utilisation & format `.nxm` (`docs/AI_CORE_USAGE.md`)](docs/AI_CORE_USAGE.md)
- [Budgets mémoire & mesures (`docs/BUDGETS.md`)](docs/BUDGETS.md)

## Démarrage Rapide & Tests Automatisés (QEMU)
```bash
./build.sh all
./build.sh sd
python3 scripts/mk_test_disk.py build/test_disk.img
./run.sh
# Suite complète (build, ELF W^X, image SD Pi 4, convertisseur .nxm, boot SMP, réseau TAP/PCAP, setup + TLS 1.3 + AI Core + persistance) :
python3 tests/run_all.py
```

## NexOS autonome sur Raspberry Pi 4 (8 Go)

Le noyau sert la console **NexOS Control** à la racine de son serveur HTTP/HTTPS.
Le navigateur affiche la console et le Pi fournit les données et exécute
l’inférence. Le PC n’a besoin d’aucune passerelle Python pour cette console.

Dans **Assistant IA**, la console utilise directement l’API native et conserve
un court contexte dans l’onglet. Déposer sur la carte un modèle compatible au
format `MODEL.NXM` et vérifier son chargement dans la console. L’interface
affiche le débit mesuré par le moteur embarqué pour chaque réponse. La
qualité du dialogue dépend du modèle et du contexte pris en charge.

Le moteur natif prend en charge les modèles .nxm de NexOS. Le modèle GGUF
Qwen2.5 utilisé dans la démonstration hôte exige un portage distinct. Le
client HTTPS sortant nécessaire à la recherche Web et le parcours
d’installation déclenché depuis le chat restent à développer pour cette
configuration. Le démarrage et le benchmark sur le Pi 4 physique restent à
valider. [Guide d’installation](docs/INSTALLATION.md)

## NexOS Control et assistant conversationnel

NexOS Control s’exécute sur votre machine, qui peut joindre le serveur NexOS.
Le modèle s’exécute dans le processus Python à partir d’un fichier GGUF local.
Les messages et la télémétrie utilisés par l’IA restent sur votre machine.
Une fois le modèle et les dépendances installés, l’inférence fonctionne sans Internet.
Le compte NexOS sert à ouvrir la console. L’assistant
reçoit les six derniers échanges et un résumé de la télémétrie disponible
avec les permissions du compte. Il explique les problèmes et propose des
étapes de diagnostic en lecture seule. La conversation reste en mémoire dans
l’onglet jusqu’à sa fermeture, son rechargement ou la déconnexion.

Avec Node.js 22.12+ ou 24 et Python 3.10+, téléchargez une seule fois un modèle
de conversation GGUF, par exemple [Qwen2.5 1.5B Instruct Q4_K_M](https://huggingface.co/Qwen/Qwen2.5-1.5B-Instruct-GGUF), et placez-le dans un dossier local.

```bash
npm ci
npm run build
python3 -m venv ~/nexos-control-venv
~/nexos-control-venv/bin/python -m pip install llama-cpp-python
read -rsp 'Jeton de la passerelle IA : ' NEXOS_AI_GATEWAY_TOKEN
export NEXOS_AI_GATEWAY_TOKEN
NEXOS_URL=https://nexos.example ~/nexos-control-venv/bin/python scripts/nexos_ai_gateway.py \
  --control-dir dist --model-path /chemin/qwen2.5-1.5b-instruct-q4_k_m.gguf
```

Remplacer `nexos.example` par l’adresse du serveur, puis ouvrir
`http://127.0.0.1:8765/` sur l’hôte. Pour un certificat NexOS autosigné,
indiquer son certificat de confiance via `SSL_CERT_FILE` et utiliser le nom
inscrit dans celui-ci. Le certificat intégré est régénéré au démarrage.
Sous QEMU, pour un essai local, utiliser `NEXOS_URL=http://127.0.0.1:18080`
avec la redirection HTTP active. Pour un accès à distance, garder l’écoute sur localhost et passer par un tunnel SSH ou un
reverse proxy HTTPS. Le jeton de la passerelle protège ses routes d’intégration.

### Sources Web et vitesse de l’assistant

Pour autoriser certaines sources publiques, exporter par exemple
`NEXOS_AI_WEB_HOSTS=www.raspberrypi.com,docs.python.org` avant de lancer la
console. Dans l’assistant, joindre une adresse HTTPS depuis un domaine autorisé.
La requête Web contient l’adresse seule. L’extrait sert de référence pour la
réponse et les poids du modèle restent inchangés. Le mode local fonctionne
aussi lorsque la liste de domaines est vide.

Pour mesurer la vitesse sur ta propre machine :

```bash
~/nexos-control-venv/bin/python scripts/benchmark_local_ai.py \
  /chemin/qwen2.5-1.5b-instruct-q4_k_m.gguf --threads 2
```

Le script mesure le chargement, le temps au premier texte et les jetons par
seconde. Le réglage `--model-threads` permet d’utiliser le nombre de threads
qui donne les meilleurs résultats sur la machine.

Pour construire une application EL0 ou préparer une image après une
modification du système, voir le [guide de déploiement](docs/INSTALLATION.md).

Mesure de référence sur la machine de développement, limitée à deux cœurs
CPU, avec Qwen2.5 1.5B Q4_K_M et trois mesures à chaud de 96 jetons.

| Threads | Débit médian | Temps médian au premier texte |
| --- | ---: | ---: |
| 1 | 14,86 jetons/s | 1,09 s |
| 2 | 20,51 jetons/s | 1,04 s |
| 3 | 15,42 jetons/s | 1,15 s |

Ces chiffres mesurent le modèle. Le temps total dans la console inclut
la télémétrie NexOS et, lorsqu’une source est jointe, son téléchargement.

### Rechercher les sources d’une application

Démarrer la console avec `NEXOS_AI_APP_SEARCH=1`. Dans **Assistant IA**,
ouvrir **Rechercher une application sur le Web**, saisir le nom public du
projet et envoyer. Seuls ces mots-clés sont transmis à l’API publique de
GitHub. L’assistant local reçoit les résultats pour expliquer les points de
compatibilité à vérifier et les étapes d’intégration.

La présence d’un dépôt dans les résultats ne valide pas sa compatibilité.
Une application revue et adaptée à NexOS peut être compilée avec
`NEXOS_APP_SOURCE` selon le [guide de déploiement](docs/INSTALLATION.md).
