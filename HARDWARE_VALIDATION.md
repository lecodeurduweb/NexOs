# NexOS — Validation Matérielle Raspberry Pi 4 Model B (`HARDWARE_VALIDATION.md`)

**Statut global matériel réel : NON TESTÉ SUR MATÉRIEL PHYSIQUE**  
*(Toutes les vérifications actuelles ont été exécutées sur `qemu-system-aarch64 -machine virt,gic-version=2,virtualization=on`.)*

---

## 1. État des pilotes Raspberry Pi 4 (BCM2711)

| Composant | Fichier(s) | Implémentation | Contrôle automatisé / QEMU | Validation Matériel Réel |
|---|---|---|---|---|
| **Boot ARM64 & EL2→EL1** | `boot/entry.S` | Réelle | **PASS** (4 cœurs SMP) | **NOT TESTED** |
| **GIC-400 / Timer ARM** | `drivers/gicv2.rs`, `arch/arm64/timer.rs` | Registres matériels, IRQ/horloge découvertes via DTB | **PASS sur QEMU `virt` uniquement** (GICv2 et ticks génériques) | **NOT TESTED** |
| **UART PL011 / Mini-UART** | `drivers/uart/`, `arch/arm64/boards/rpi4/mod.rs` | PL011/AUX MMIO; routage GPIO Pi 4 configuré au démarrage | **PASS PL011 sur QEMU `virt` uniquement**; routage GPIO/horloge BCM2711 non couvert | **NOT TESTED** |
| **EMMC2 (SD/microSD)** | `drivers/block/sd_emmc2.rs` | Pilote MMIO + test de bus simulé | **PASS du mock seulement** (contrôle de flux simulé; aucun contrôleur/carte réel) | **NOT TESTED** |
| **GENET v5 (Ethernet GbE)** | `drivers/net/genet.rs` | Pilote MMIO/DMA + test de ring simulé | **PASS du mock seulement** (pas de DMA, PHY ou trafic réseau matériel) | **NOT TESTED** |
| **RNG200 (CSPRNG)** | `drivers/rng_bcm2711.rs` | MMIO + test simulé | **PASS du mock seulement** | **NOT TESTED** |
| **USB (xHCI / VL805 PCIe)** | — | **NON IMPLÉMENTÉ** | — | **NOT TESTED** |

> **Note USB** : Le Raspberry Pi 4 Model B utilise un contrôleur **VIA Labs VL805 xHCI** connecté via **PCIe Gen2** sur le BCM2711. Aucun pilote PCIe ni xHCI n'est encore implémenté dans NexOS. L'USB est donc explicitement classé **NON IMPLÉMENTÉ**.

> **Interprétation des contrôles** : les tests MMIO/bus mockés manipulent de la mémoire simulée et ne prouvent ni le décodage MMIO BCM2711, ni le séquencement électrique, ni les transferts DMA ou la communication avec une carte SD/PHY. Les vérifications QEMU `virt` de l'UART et du timer utilisent le matériel virtuel de QEMU, pas le routage UART, le contrôleur EMMC2 ni GENET du Pi 4. Aucun test physique n'a été exécuté.

---

## 2. Préparation de la carte microSD

1. Générer l'image SD MBR + FAT32 :
   ```bash
   ./build.sh sd
   ```
   Cela produit `build/rpi4/nexos-rpi4-sd.img` (32 MiB, partition 1 FAT32 LBA active `0x80`, alignée à 2048 secteurs).
2. Flasher l'image sur la carte microSD (remplacer `/dev/sdX` par le périphérique réel) :
   ```bash
   sudo dd if=build/rpi4/nexos-rpi4-sd.img of=/dev/sdX bs=4M status=progress conv=fsync
   ```
3. **Ajouter le firmware propriétaire VideoCore (obligatoire)** :  
   Monter la partition FAT32 (`KERNEL8.IMG`, `CONFIG.TXT`, `CMDLINE.TXT`, `README.TXT`) et copier depuis le dépôt officiel `raspberrypi/firmware` (`boot/`) :
   - `start4.elf`
   - `fixup4.dat`
   - `bcm2711-rpi-4-b.dtb`

---

## 3. Procédure de premier démarrage physique

1. Connecter un adaptateur **USB-UART (3.3V)** sur les broches GPIO Raspberry Pi 4 :
   - **GPIO 14 (Pin 8, TXD0)** → RX de l'adaptateur
   - **GPIO 15 (Pin 10, RXD0)** → TX de l'adaptateur
   - **GND (Pin 6)** → GND
2. Ouvrir un terminal série à **115200 bauds, 8N1** (`picocom -b 115200 /dev/ttyUSB0` ou `screen /dev/ttyUSB0 115200`).
3. Insérer la carte microSD, brancher l'alimentation USB-C (5V 3A) et observer les logs de démarrage jusqu'au prompt `nexos#`.

---

## 4. Diagnostic (écran noir / absence de console UART)

- **Aucun affichage HDMI** : Normal. NexOS est **headless** (`gpu_mem=16`, aucune sortie graphique).
- **LED verte ACT ne clignote pas** : `start4.elf` / `fixup4.dat` manquants ou carte microSD mal flashée.
- **UART muet** :
  - Vérifier le croisement TX/RX et la masse (GND).
  - Vérifier que `config.txt` contient bien `enable_uart=1`, `uart_2ndstage=1`, `dtoverlay=disable-bt`, `arm_64bit=1`.
- **Blocage après `uart_2ndstage`** : Vérifier la présence de `bcm2711-rpi-4-b.dtb` et que `kernel8.img` est bien à la racine FAT32.

---

## 5. Procédure de récupération

1. Retirer la carte microSD du Raspberry Pi 4.
2. La monter sur un PC hôte, vérifier/restaurer `kernel8.img`, `config.txt` et les fichiers `start4.elf`, `fixup4.dat`, `bcm2711-rpi-4-b.dtb`.
3. En cas de corruption de `/disk/NEXUSERS.DB` ou de la partition, reflasher `build/rpi4/nexos-rpi4-sd.img` via `dd` et recopier les 3 fichiers firmware.
