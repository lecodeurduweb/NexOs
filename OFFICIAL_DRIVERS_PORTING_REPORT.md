# OFFICIAL_DRIVERS_PORTING_REPORT.md — Portage des pilotes officiels Raspberry Pi 4 (BCM2711) vers NexOS

Date du constat : 2026-12-11 (revue PR #15 effectuée le 2026-12-11)
Branche de travail : `port/official-drivers-rpi4-gpio` (créée depuis `main` @ `f8225257726777654a8fdf9cd6ad055f358ad7d9`)

## 1. Inventaire des pilotes (état au relevé, branche `main`)

| Pilote | Fichier | État constaté |
|---|---|---|
| SD/eMMC EMMC2 | `drivers/block/sd_emmc2.rs` | IMPLÉMENTÉ (MMIO réel) — tests mocks uniquement — NON VALIDÉ matériel |
| Ethernet GENET | `drivers/net/genet.rs` | IMPLÉMENTÉ — self-test simulé — NON VALIDÉ PHY/matériel |
| UART PL011 / Mini-UART | `drivers/uart/pl011.rs`, `mini_uart.rs` | IMPLÉMENTÉ — NON VALIDÉ sur Pi4 réel |
| RNG200 | `drivers/rng_bcm2711.rs` | IMPLÉMENTÉ + test mock — NON VALIDÉ matériel |
| GPIO | **ABSENT avant ce travail** | → IMPLÉMENTÉ dans cette branche (voir §3) |
| GIC / Timer / SMP / MMU | `drivers/gicv2.rs`, `arch/arm64/{timer,smp,mmu,exceptions}.rs` | IMPLÉMENTÉ — TESTÉ QEMU (virt) — Pi4 GIC-400 NON VALIDÉ |
| Mailbox VideoCore | non trouvé à la racine | ABSENT |
| USB/XHCI | non trouvé | ABSENT |
| Watchdog | non trouvé | ABSENT |
| VirtIO (QEMU) | `drivers/virtio/` | TESTÉ QEMU |

Branche canonique : `main` @ `f8225257726777654a8fdf9cd6ad055f358ad7d9`.
PR ouvertes examinées : #3, #4, #5, #7, #9, #10, #11, #12, #13, #14 (brouillons) ; #6 et #8 fusionnées. Aucun conflit avec cette branche.

## 2. Sources officielles utilisées

- Datasheet BCM2711 ARM Peripherals (RP-008248-DS) : registres GPIO à 0x00–0x8C et `GPIO_PUP_PDN_CNTRL_REG0..3` à **0xE4 / 0xE8 / 0xEC / 0xF0**, 2 bits par broche (00 = flottant, 01 = pull-up, 10 = pull-down, 11 = réservé), 16 broches par registre.
- Raspberry Pi Linux kernel : https://github.com/raspberrypi/linux — `drivers/pinctrl/bcm/pinctrl-bcm2835.c`, fonction `bcm2711_pull_config_set()` : `off = pin / 16`, `shifter = (pin % 16) * 2`, read-modify-write sur `GP_GPIO_PUP_PDN_CNTRL_REG0 + off*4` — licence GPL-2.0. Aucun code Linux copié : réimplémentation Rust indépendante.
- Device trees officiels : `arch/arm/boot/dts/bcm2711-rpi-4-b.dtb` (GPIO base 0xFE20_0000, RNG200 0xFE10_4000).

## 3. Revue technique PR #15 — point bloquant corrigé

**Constat** : la première version de `drivers/gpio.rs` utilisait l'ancienne séquence BCM2835 `GPPUD` (0x94) + `GPPUDCLK0/1` (0x98/0x9C) — **incorrecte sur BCM2711**.

**Correction (commit `399cf2f6dfa081ace2acb3e0419abbdf91641de0`)** :
- `set_pull`/`get_pull` utilisent désormais `GPIO_PUP_PDN_CNTRL_REG0..3` (0xE4–0xF0), 2 bits/broche, read-modify-write qui **préserve les champs voisins** (masque `0b11 << shift`).
- Constantes legacy GPPUD/GPPUDCLK supprimées.
- 6 tests unitaires : roundtrip fonctions (toutes banques GPFSEL), préservation des champs voisins dans GPFSEL1, set/clear niveaux (GPSET/GPCLR 0–1), rejet broches ≥ 54, pull sur les 4 registres PUP_PDN (broches 15/20/40/53), préservation des voisins dans REG0.

**Vérifications effectuées** :
- Adresses MMIO : base GPIO 0xFE20_0000 (mode low-peripheral BCM2711) — conforme DTB officiel.
- 54 broches, bornes vérifiées (`pin >= 54` → `InvalidPin`).
- Accès MMIO 100 % `read_volatile`/`write_volatile` ; GPSET/GPCLR en sémantique write-only (pas de RMW, donc pas de race entre cœurs sur ces registres) ; GPFSEL et PUP_PDN en RMW (risque théorique de concurrence multi-cœur sur la même banque — documenté, mitigation : appel sous verrou noyau si usage simultané).
- Aucun polling infini : plus aucune boucle d'attente (la séquence à délais GPPUD a disparu avec la correction).

## 4. Fichiers modifiés

- `drivers/gpio.rs` (nouveau, corrigé)
- `drivers/mod.rs` (enregistrement du module)

## 5. Résultats (preuves exactes)

- Commit de correction : `399cf2f6dfa081ace2acb3e0419abbdf91641de0` sur `port/official-drivers-rpi4-gpio`.
- Compilation noyau et `cargo test` : **non exécutées localement** (aucun toolchain dans cette session) — à confirmer via la CI GitHub de la PR #15 ; statut COMPILÉ/TESTÉ non revendiqué sans preuve CI.
- QEMU : NON TESTÉ (la machine `raspi4b` n'est pas émulée par QEMU).
- Raspberry Pi 4 physique : **NON TESTÉ** — aucune carte disponible, aucune preuve UART. Les tests mocks ne constituent PAS une validation matérielle.

## 6. Problèmes restants / prochaines étapes

1. Attendre les résultats CI de la PR #15 (build + tests) avant toute fusion — PR laissée en brouillon, **non fusionnée**.
2. Porter Mailbox (ARM↔VideoCore), Watchdog BCM2711 et USB/XHCI (absents).
3. Renforcer EMMC2/GENET/RNG200 selon PR #9–#12 ouvertes.
4. Validation physique Pi 4 8 Go selon `HARDWARE_VALIDATION.md` (UART GPIO14/15, boot, SD, GENET/DHCP, RNG200, watchdog).
