# NexOS AI Core — Guide d'Utilisation (`docs/AI_CORE_USAGE.md`)

## 1. Générer & Embarquer un Modèle `.nxm`

Le générateur hors-ligne `scripts/mk_test_model.py` produit un petit modèle **synthétique** `.nxm` v1 quantifié `Q8_0`, uniquement destiné aux tests du pipeline. Il ne contient pas les poids d'un modèle pré-entraîné et ne démontre pas la qualité de réponses utiles :

```bash
python3 scripts/mk_test_model.py build/MODEL.NXM
python3 scripts/mk_test_disk.py build/test_disk.img
```
`mk_test_disk.py` écrit automatiquement sur la partition FAT32 :
- `MODEL.NXM` (`103 262 B`) : chargé automatiquement au démarrage sur `/disk/MODEL.NXM`.
- `BAD.GGF` (`64 B`) : en-tête GGUF v3 permettant de vérifier le rejet diagnostique des modèles non convertis.

Le heap noyau reste plafonné à 64 Mio. Les poids, le cache KV et les buffers d'inférence sont alloués dans l'arène AI dédiée (plafond virtuel par défaut de 5 Gio, au plus 8 Gio), et non dans le heap. La RAM disponible est déterminée par l'allocateur physique et reste bornée par sa réserve système `max(128 Mio, 25 % de la RAM détectée)` et sa marge de tables de pages. Le tokenizer et les petites structures restent sur le heap et sont limités par son budget disponible.

Le chargeur lit et parse le fichier par blocs FAT32, met à jour le CRC-32 au fil de l'eau et place les tenseurs directement dans l'arène : il ne conserve pas de copie complète du modèle, ni dans le heap ni dans l'arène. Le tokenizer reste sur le heap et son estimation mémoire est vérifiée avant sa construction.
Les prompts d'inférence sont limités à 4 096 octets, et le contexte d'entrée est tronqué pour réserver la place aux tokens de sortie demandés (64 au maximum).

Pour convertir hors-ligne un modèle, utiliser `scripts/convert_to_nxm.py`. Le chemin v1 conserve le support Llama/SentencePiece ; v2 prend en charge Qwen2/GPT-2 BPE avec merges GGUF, IDs spéciaux, epsilon RMSNorm et biais Q/K/V. Les fixtures `scripts/test_real_ai_model.py` et `scripts/test_real_qwen_model.py` exercent des poids pré-entraînés sous QEMU ; vérifiez les checks CI du SHA concerné pour leur résultat. Le convertisseur matérialise les tenseurs en mémoire hôte ; la conversion d'un modèle de plusieurs centaines de millions de paramètres peut nécessiter plusieurs Gio et n'est donc pas adaptée à une conversion sur le Pi 4. Le runtime NexOS reste Q8_0 ; Q4 n'est pas pris en charge.

Le format v2 ne signifie pas que le tokenizer est entièrement compatible : la parité complète du pré-traitement Unicode avec les tokenizers officiels n'est pas démontrée. Les tests conversationnels d'un modèle donné ne remplacent pas cette vérification générale.

### Modèle conversationnel validé comme candidat

Le candidat intégré aux tests est `Qwen/Qwen2.5-0.5B-Instruct`, licence Apache-2.0 :

- architecture Qwen2 : 24 couches, largeur 896, FFN 4864, 14 têtes Q, 2 têtes KV ;
- vocabulaire officiel : 151936 entrées ;
- tokenizer GPT-2 BPE officiel ;
- IDs spéciaux : BOS 151643, EOS 151645 ;
- RMSNorm epsilon : `1e-6`, RoPE theta : `1 000 000` ;
- poids GGUF testés : `bartowski/Qwen2.5-0.5B-Instruct-GGUF/Qwen2.5-0.5B-Instruct-Q8_0.gguf`, 531068480 octets, SHA-256 `25130A98AA782284A7DABEA0C23245B2FD371ED47244E79D78B8EC23245FDF96` ;
- modèle NXM v2 produit : 557883516 octets, SHA-256 `53C8613D6CADAD18401958D75CAAC6398D236FE646A7EDA0C990EFF54EA85B90`.

Ces empreintes proviennent d'une conversion reproductible. Le test CI télécharge les poids, vérifie les sommes, convertit en NXM v2, crée un disque FAT32 de 640 Mio et vérifie la conversation française sous QEMU. Cette validation n'est pas un test du Raspberry Pi 4 physique.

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
- **Conversation modèle (`POST`)** :
  ```bash
  curl -k -X POST -H "Authorization: Bearer $TOKEN" \
    -H "Content-Type: application/json" \
    -d '{"prompt":"nexos status","max_tokens":24}' \
    https://127.0.0.1:18443/api/v1/ai/chat
  ```
  La réponse contient un `conversation_id` à renvoyer dans les tours suivants. L'historique est volatil et borné ; sans modèle chargé, l'API retourne `503 model_unavailable`.
  Si le modèle chargé annonce les marqueurs ChatML, NexOS construit le prompt avec les rôles system/user/assistant. Sinon, il garde le format textuel historique. Le formatage seul ne garantit pas une bonne conversation.
- **Benchmark NEON Q8_0 (`POST`)** :
  ```bash
  curl -k -X POST -H "Authorization: Bearer $TOKEN" https://127.0.0.1:18443/api/v1/ai/bench
  ```
- **Décharger / Charger un modèle depuis `/disk` (`POST`, `PERM_AI_ADMIN`)** :
  ```bash
  curl -k -X POST -H "Authorization: Bearer $TOKEN" https://127.0.0.1:18443/api/v1/ai/unload
  curl -k -X POST -H "Authorization: Bearer $TOKEN" "https://127.0.0.1:18443/api/v1/ai/load?path=/disk/MODEL.NXM"
  ```
