# NexOS AI Core — Guide d'Utilisation (`docs/AI_CORE_USAGE.md`)

## 1. Générer & Embarquer un Modèle `.nxm` v1

Le générateur hors-ligne `scripts/mk_test_model.py` produit un modèle Transformer `.nxm` v1 quantifié `Q8_0` (sans aucune dépendance Python à l'intérieur de NexOS) :

```bash
python3 scripts/mk_test_model.py build/MODEL.NXM
python3 scripts/mk_test_disk.py build/test_disk.img
```
`mk_test_disk.py` écrit automatiquement sur la partition FAT32 :
- `MODEL.NXM` (`103 262 B`) : chargé automatiquement au démarrage sur `/disk/MODEL.NXM`.
- `BAD.GGF` (`64 B`) : en-tête GGUF v3 permettant de vérifier le rejet diagnostique des modèles non convertis.

Le heap noyau reste plafonné à 64 Mio. Le staging `.nxm`, les poids, le cache KV et les buffers d'inférence sont alloués dans l'arène AI dédiée (plafond virtuel par défaut de 5 Gio, au plus 8 Gio), et non dans le heap. La RAM disponible est déterminée par l'allocateur physique et reste bornée par sa réserve système `max(128 Mio, 25 % de la RAM détectée)` et sa marge de tables de pages. Le tokenizer et les petites structures restent sur le heap et sont limités par son budget disponible.

Le chargeur lit le fichier directement dans un tampon de l'arène, sans le copier d'abord dans le heap du noyau. Il construit ensuite les tenseurs dans l'arène puis libère le tampon source. Cette première intégration conserve temporairement le fichier entier pendant la construction du modèle : le pic mémoire doit pouvoir contenir à la fois le fichier et le modèle chargé. Un parseur réellement incrémental, qui éliminerait ce doublon, reste à faire.
Les prompts d'inférence sont limités à 4 096 octets, et le contexte d'entrée est tronqué pour réserver la place aux tokens de sortie demandés (64 au maximum).

## 2. Utilisation depuis le Shell EL0 (`nexos#`, via `SYS_AI_CMD = 29`)

```text
nexos# ai status
nexos# ai ask nexos status
nexos# ai bench
nexos# ai unload
nexos# ai load /disk/MODEL.NXM
```
Exemple de sortie mesurée sous QEMU `virt` avant la dernière mise à jour mémoire (à remesurer) :
```text
  AI>  arm64 neon q8 inference engine active [cortex-a72 smp tls1.3 ready].
  [stats: prompt_toks=4 gen_toks=13 elapsed_us=26620 speed=488.35 tok/s aborted=false]
```

## 3. API HTTP/HTTPS TLS 1.3 (`/api/v1/ai/*`)

Tous les appels nécessitent une authentification valide (`Basic` ou `Bearer <token>`). Les opérations de chargement/déchargement exigent le rôle `admin` (`PERM_AI_ADMIN`) :

- **État du moteur et budget RAM (`GET`)** :
  ```bash
  curl -k -H "Authorization: Bearer $TOKEN" https://127.0.0.1:18443/api/v1/ai
  ```
- **Inférence (`POST`)** :
  ```bash
  curl -k -X POST -H "Authorization: Bearer $TOKEN" \
    "https://127.0.0.1:18443/api/v1/ai/infer?prompt=nexos%20status&max_tokens=24"
  ```
- **Benchmark NEON Q8_0 (`POST`)** :
  ```bash
  curl -k -X POST -H "Authorization: Bearer $TOKEN" https://127.0.0.1:18443/api/v1/ai/bench
  ```
- **Décharger / Charger un modèle depuis `/disk` (`POST`, `PERM_AI_ADMIN`)** :
  ```bash
  curl -k -X POST -H "Authorization: Bearer $TOKEN" https://127.0.0.1:18443/api/v1/ai/unload
  curl -k -X POST -H "Authorization: Bearer $TOKEN" "https://127.0.0.1:18443/api/v1/ai/load?path=/disk/MODEL.NXM"
  ```
