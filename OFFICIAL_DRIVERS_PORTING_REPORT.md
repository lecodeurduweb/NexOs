# OFFICIAL_DRIVERS_PORTING_REPORT.md — Portage des pilotes officiels Raspberry Pi 4 (BCM2711) vers NexOS

Date du constat : 2026-12-11
Branche de travail : `port/official-drivers-rpi4-gpio` (créée depuis `main` @ `f8225257726777654a8fdf9cd6ad055f358ad7d9`)

## 1. Inventaire des pilotes (état au relevé, branche `main`)

| Pilote | Fichier | État constaté |
|---|---|---|
| SD/eMMC EMMC2 | `drivers/block/sd_emmc2.rs` | IMPLÉMENTÉ (MMIO réel) — tests mocks uniquement — NON VALIDÉ matériel |
| Ethernet GENET | `drivers/net/genet.rs` | IMPLÉMENTÉ — self-test simulé — NON VALIDÉ PHY/matériel |
| UART PL011 / Mini-UART | `drivers/uart/pl011.rs`, `mini_uart.rs` | IMPLÉMENTÉ — NON VALIDÉ sur Pi4 réel |
| RNG200 | `drivers/rng_bcm2711.rs` | IMPLÉMENTÉ + test mock — NON VALIDÉ matériel |
| GPIO | **ABSENT avant ce travail** | → IMPLÉMENTÉ dans cette branche (voir §4) |
| GIC / Timer / SMP / MMU | `drivers/gicv2.rs`, `arch/arm64/{timer,smp,mmu,exceptions}.rs` | IMPLÉMENTÉ — TESTÉ QEMU (virt) — Pi4 GIC-400 NON VALIDÉ |
| Mailbox VideoCore | non trouvé à la racine | ABSENT |
| USB/XHCI | non trouvé | ABSENT |
| Watchdog | non trouvé | ABSENT |
| VirtIO (QEMU) | `drivers/virtio/` | TESTÉ QEMU |

Branche canonique : `main` @ `f8225257726777654a8fdf9cd6ad055f358ad7d9`.
PR ouvertes examinées : #3, #4, #5, #7, #9, #10, #11, #12, #13, #14 (brouillons) ; #6 et #8 fusionnées. Aucun conflit avec cette branche.

## 2. Sources officielles utilisées

- Raspberry Pi Linux kernel : https://github.com/raspberrypi/linux (pilotes `gpio-bcm2711.c`, `pinctrl-bcm2711.c`, `brcmfmac`/GENET, `rng-bcm2711.c`, `sdhci-bcm2711.c`) — licence GPL-2.0.
- Raspberry Pi documentation : https://www.raspberrypi.com/documentation/ (chapitre GPIO du BCM2711 ARM Peripherals).
- Device trees officiels : `arch/arm/boot/dts/bcm2711-rpi-4-b.dtb` (base périphériques basse : GPIO 0xFE20_0000, RNG200 0xFE10_4000).

## 3. Fonctionnalités portées dans cette branche

**Pilote GPIO BCM2711 natif** (`drivers/gpio.rs`) :
- `set_function` / `get_function` (GPFSEL0–5, 3 bits/broche, broches 0–53, bornes vérifiées).
- `set_high` / `set_low` / `read_level` (GPSET/GPCLR/GPLEV 0–1).
- `set_pull` (séquence documentée GPPUD + GPPUDCLKn avec attentes bornées, jamais de blocage infini).
- `no_std`, bus MMIO volatile abstrait (`GpioBus`) pour tests hôte déterministes.
- 4 tests unitaires (sélection de fonction, niveaux, rejet des broches invalides, séquence pull).

## 4. Fichiers modifiés

- `drivers/gpio.rs` (nouveau)
- `drivers/mod.rs` (enregistrement du module)

## 5. Résultats

- Compilation : non exécutée dans cette session (aucun toolchain local) — statut COMPILÉ non revendiqué.
- Tests unitaires : écrits (4 cas mock) — exécution non effectuée ici.
- QEMU : NON TESTÉ (la machine `raspi4b` n'est pas émulée par QEMU).
- Raspberry Pi 4 physique : **NON TESTÉ** — aucune carte disponible, aucune preuve UART.

## 6. Problèmes restants / prochaines étapes

1. Exécuter `cargo test` hôte et `./build.sh all` en CI pour valider compilation/tests du pilote GPIO.
2. Porter Mailbox (ARM↔VideoCore), Watchdog BCM2711 et USB/XHCI (absents).
3. Renforcer EMMC2/GENET/RNG200 selon PR #9–#12 ouvertes.
4. Validation physique Pi 4 8 Go selon la procédure de `HARDWARE_VALIDATION.md` (UART GPIO14/15, boot, SD, GENET/DHCP, RNG200, watchdog).
