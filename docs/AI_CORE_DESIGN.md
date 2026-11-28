# NexOS AI Core — Architecture & Conception (`docs/AI_CORE_DESIGN.md`)

> **État d'implémentation** : **`TESTÉ (QEMU)`** *(Cible Raspberry Pi 4 : `COMPILÉ / NON TESTÉ SUR MATÉRIEL`)*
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
2. **Détection GGUF diagnostique (`inspect_gguf`)** : si un fichier externe `.gguf` est soumis, NexOS détecte sa version et son nombre de tenseurs et retourne une erreur explicite sans dépendance C++ tierce.
3. **Tokenizer (`ai_core/tokenizer.rs`)** : table de vocabulaire UTF-8 intégrée dans `.nxm`, encodage greedy longest-match avec fallback octet.
4. **Blocs Transformer (`forward_token`)** :
   - Déquantification de plongement (`tok_emb`).
   - Par couche : `RMSNorm` (`fsqrt` matériel AArch64), projections `Wq/Wk/Wv` via NEON Q8_0 GEMV, encodage positionnel rotatif (**RoPE** précalculé), cache **KV** par couche, attention causale GQA/MHA (`dot_f32` + `softmax`), projection `Wo` + résiduel, puis FFN **SwiGLU** (`w2(silu(w1(norm(x))) * w3(norm(x)))`).
   - Projection classificateur finale (`w_cls` ou poids liés) + échantillonnage glouton / Top-K température + indicateur `ABORT_FLAG`.

## 3. Gouvernance Mémoire & Supervision (`ai_core/mod.rs`)

- **Budget effectif** : plafonné à **5 Gio virtuels** par défaut, puis borné à l'arène et à la mémoire physique réellement libre. L'allocateur physique conserve `max(128 Mio, 25 % des cadres RAM détectés)` et sa marge de tables de pages. Le heap global reste limité à 64 Mio ; seuls le tokenizer et les petites structures temporaires y sont alloués.
- **Zéro swap sur carte SD** : vérification stricte `required_bytes <= active_budget_bytes` avant toute allocation de tenseurs.
- **Admission avant lecture** : la taille du fichier modèle est vérifiée avec `stat` avant allocation d'un tampon dans l'arène AI. Le VFS/FAT32 lit dans ce tampon sans construire une copie complète dans le heap noyau. La construction du modèle copie les poids dans des allocations d'arène dédiées, puis libère le tampon source ; le budget d'admission tient compte du pic file + modèle.
- **Démon supervisé** : enregistré sous le nom `ai-core` dans `kernel/services.rs` (priorité `135`, politique `RestartPolicy::Always`).

### Arène physique dédiée (`memory/ai_arena.rs`)

- L'allocateur physique maintient des bitmaps séparés pour disponibilité, allocation et propriété AI. Les chemins de libération noyau et AI sont distincts : `free_frame` refuse les cadres AI, et `free_ai_frame` refuse les cadres noyau, réservés, hors RAM, non alloués ou déjà libérés.
- L'arène utilise une plage virtuelle EL1 propre (`0x0000_3000_0000_0000`), réserve les cadres physiques au fur et à mesure, les mappe sans remplacer une traduction existante, et préserve `max(128 Mio, 25 % des cadres RAM détectés)`, plus une marge de 17 Mio pour les tables de pages du mapping 4 Kio.
- La limite virtuelle est configurable jusqu'à 8 Gio (5 Gio par défaut). Le plafond du heap noyau reste 64 Mio. Les allocations de l'arène sont alignées, initialisées à zéro, libérables et les pages libres en fin d'arène peuvent être désallouées.
- **Limite actuelle** : le staging complet du fichier reste résident pendant la construction du modèle, ce qui requiert temporairement mémoire pour le fichier et le modèle. Le parseur incrémental, la validation avec des poids pré-entraînés représentatifs et les essais sur Pi 4 physique restent à faire.

## 4. Mesures Vérifiées (QEMU `virt`, Cortex-A72)

- Modèle de validation `/disk/MODEL.NXM` (`103 262 B`, `dim=64`, `hidden=128`, `2` couches, `4` têtes, `vocab=64`, `Q8_0`) :
  - La mesure précédente de **`168 KiB`** et le débit **`429.05 – 488.35 tok/s`** sont des références QEMU antérieures à l'ajout du comptage mémoire complet du tokenizer et des buffers ; elles doivent être remesurées après compilation.
