# NexOS AI Core — Architecture & Conception (`docs/AI_CORE_DESIGN.md`)

> **État d'implémentation** : moteur `.nxm` Q8_0 et API de conversation implémentés. La CI ARM64/QEMU est la référence de validation pour chaque révision ; le modèle pré-entraîné et le Raspberry Pi 4 physique restent non validés.
>
> **Architecture retenue** : Moteur d'inférence **100 % natif ARM64 en Rust `no_std` + assembleur AArch64 NEON SIMD** (`ai_core/` + `arch/arm64/neon_gemv.S`), sans aucune dépendance à Linux, Python, POSIX `libc`, ou `llama.cpp` à l'exécution.

---

## 1. Noyaux Assembleur AArch64 NEON SIMD (`arch/arm64/neon_gemv.S`)

- **`nexos_neon_dot_f32(a, b, n)`** : produit scalaire vectoriel 4×`f32` par cycle (`ld1 {v1.4s}`, `fmla v0.4s`, réduction `faddp`) avec reliquat scalaire.
- **`nexos_neon_gemv_q8_0(out, mat_q8, x, rows, cols)`** : multiplication matrice-vecteur quantifiée **Q8_0** (blocs de 32 poids `i8` + facteur d'échelle `f32` = `36 octets/bloc`), élargissement vectoriel `sxtl`/`sxtl2` (`i8→i16→i32→f32` via `scvtf`), accumulation `fmla`/`fmadd`.
- **Sécurité sous préemption SMP** : `neon_gemv.S` n'utilise que les registres `v0..v7`, `v16..v18` et `TrapFrame` (`arch/arm64/vectors.S`) sauvegarde/restaure intégralement `Q0..Q31`, `FPCR`, `FPSR` à chaque interruption timer.
- **Auto-test au démarrage (`tensor::self_test()`)** : compare les résultats NEON aux boucles scalaires IEEE-754 (`tolérance < 1e-3`).

## 2. Pipeline Transformer Causal (`ai_core/model.rs`)

1. **Format binaire `.nxm` v1 (`ai_core/format.rs`)** : en-tête 64 octets (`NXM1`), hyperparamètres (`vocab_size`, `dim`, `hidden_dim`, `n_layers`, `n_heads`, `n_kv_heads`, `max_seq`, `quant_type=Q8_0`, `rope_theta`, `flags`).
2. **Détection GGUF diagnostique (`inspect_gguf`)** : le noyau détecte un GGUF reçu à la place d'un `.nxm` et le rejette explicitement. La conversion est un outil hôte hors-ligne (`scripts/convert_to_nxm.py`), limité à GGUF v2/v3 `llama` et aux poids F32/F16/Q8_0.
3. **Tokenizer (`ai_core/tokenizer.rs`)** : vocabulaire intégré au `.nxm`; segmentation Viterbi guidée par les scores, espace SentencePiece et tokens byte-fallback.
4. **Blocs Transformer (`forward_token`)** :
   - Déquantification de plongement (`tok_emb`).
   - Par couche : `RMSNorm` (`fsqrt` matériel AArch64), projections `Wq/Wk/Wv` via NEON Q8_0 GEMV, encodage positionnel rotatif (**RoPE** précalculé), cache **KV** par couche, attention causale GQA/MHA (`dot_f32` + `softmax`), projection `Wo` + résiduel, puis FFN **SwiGLU** (`w2(silu(w1(norm(x))) * w3(norm(x)))`).
   - Projection classificateur finale (`w_cls` ou poids liés) + échantillonnage glouton / Top-K température + indicateur `ABORT_FLAG`.

## 3. Gouvernance Mémoire & Supervision (`ai_core/mod.rs`)

- **Budget effectif** : plafonné à **5 Gio virtuels** par défaut, puis borné à l'arène et à la mémoire physique réellement libre. L'allocateur physique conserve `max(128 Mio, 25 % des cadres RAM détectés)` et sa marge de tables de pages. Le heap global reste limité à 64 Mio ; seuls le tokenizer et les petites structures temporaires y sont alloués.
- **Zéro swap sur carte SD** : vérification stricte `required_bytes <= active_budget_bytes` avant toute allocation de tenseurs.
- **Chargement en flux** : le VFS/FAT32 expose un lecteur séquentiel cluster par cluster. Le parseur remplit directement les allocations finales de tenseurs dans l'arène, calcule le CRC-32 incrémentalement et vérifie la taille exacte à la fin ; aucune copie complète du fichier n'est conservée. Le tokenizer reste en mémoire heap, avec estimation et contrôles de budget.
- **Démon supervisé** : enregistré sous le nom `ai-core` dans `kernel/services.rs` (priorité `135`, politique `RestartPolicy::Always`).

### Arène physique dédiée (`memory/ai_arena.rs`)

- L'allocateur physique maintient des bitmaps séparés pour disponibilité, allocation et propriété AI. Les chemins de libération noyau et AI sont distincts : `free_frame` refuse les cadres AI, et `free_ai_frame` refuse les cadres noyau, réservés, hors RAM, non alloués ou déjà libérés.
- L'arène utilise une plage virtuelle EL1 propre (`0x0000_3000_0000_0000`), réserve les cadres physiques au fur et à mesure, les mappe sans remplacer une traduction existante, et préserve `max(128 Mio, 25 % des cadres RAM détectés)`, plus une marge de 17 Mio pour les tables de pages du mapping 4 Kio.
- La limite virtuelle est configurable jusqu'à 8 Gio (5 Gio par défaut). Le plafond du heap noyau reste 64 Mio. Les allocations de l'arène sont alignées, initialisées à zéro, libérables et les pages libres en fin d'arène peuvent être désallouées.
- **Validation / limites** : le modèle embarqué par `scripts/mk_test_model.py` est synthétique et valide le chemin de calcul, pas la qualité d'un modèle entraîné. Aucun modèle pré-entraîné n'a été validé de bout en bout ; Q4 n'est pas pris en charge. La validation Pi 4 physique reste à faire. Les résultats CI doivent être consultés sur le SHA exact avant de déclarer la suite validée.

## 4. API de conversation

- `POST /api/v1/ai/chat` utilise le modèle `.nxm` chargé, retourne `503 model_unavailable` si aucun modèle n'est chargé, et accepte `prompt`, `max_tokens` ainsi qu'un `conversation_id` numérique dans le corps JSON.
- L'historique est volatil et borné à 8 conversations, 6 tours chacune et 4 Kio de contexte ; il est isolé par utilisateur. Ce n'est pas un mode diagnostic ni une preuve de qualité conversationnelle.

## 5. Mesures de référence (QEMU `virt`, Cortex-A72)

- Modèle de validation `/disk/MODEL.NXM` (`103 262 B`, `dim=64`, `hidden=128`, `2` couches, `4` têtes, `vocab=64`, `Q8_0`) :
  - La mesure précédente de **`168 KiB`** et le débit **`429.05 – 488.35 tok/s`** sont des références QEMU antérieures à l'ajout du comptage mémoire complet du tokenizer et des buffers ; elles doivent être remesurées après compilation.
