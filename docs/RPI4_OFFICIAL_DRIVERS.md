# Pilotes matériels Raspberry Pi 4 Model B

Cible : BCM2711 AArch64, Raspberry Pi 4 Model B 8 Gio, démarrage bare-metal via le firmware officiel. Les pilotes actifs utilisent les registres du SoC via MMIO et les abstractions mémoire et IRQ de NexOS. Le verdict matériel de cette campagne est **NON TESTÉ**.

## Références et licences

- Linux amont est figé au commit [`13781efe819fdb9a5f5b786f7711214566dde6f0`][linux]. Les chemins Linux du tableau se résolvent sous ce commit. Les licences citées sont celles des références, avec leurs variantes SPDX d'origine.
- Le firmware de démarrage et le DTB sont figés à [Raspberry Pi firmware 1.20260915][firmware], commit `6f0881cba8bea8ec24956a5718714730e9936ec5`. Les binaires Broadcom sont distribués sous leur [licence firmware][broadcom-license]. La génération SD vérifie les empreintes des fichiers. Les sources du DTB sont détaillées dans [bcm2711.dtsi][soc] et [bcm2711-rpi-4-b.dts][board].
- La [documentation Raspberry Pi][rpi-docs] est figée au commit `dca9d9cedacc285d6376b89a3079dfea04a304d2` et le [manuel BCM2711][bcm2711] est la révision 4 du 18 janvier 2022 (`cfcff44-clean`). Pour les contrôleurs génériques, voir aussi les spécifications Arm PL011, GICv2 et Generic Timer et les spécifications SD Association SD/SDHCI.
- Aucun fichier LICENSE racine ni champ `license` dans Cargo.toml n'établit une licence générale pour NexOS au point de départ. Le code C de référence GENET est GPL-2.0-only. Les changements NexOS utilisent ses interfaces Rust existantes et les faits matériels vérifiés, dont les offsets, champs, formats de trames et contraintes temporelles. Aucun fichier ni bloc de code Linux n'a été importé. Une reprise directe du code GPL demanderait une décision de licence du mainteneur et la conservation des avis et licences applicables.

## GENET v5 et PHY Ethernet

- [bcmgenet.c][genet], [bcmgenet.h][geneth] et [unimac.h][unimac] décrivent les banques UniMAC, le reset, la purge, les registres des anneaux, les interruptions et les descripteurs. [bcmmii.c][bcmmii], [mdio-bcm-unimac.c][mdio], [broadcom.c][phy] et le [binding GENET][binding] documentent MDIO, RGMII et les PHY Broadcom. [bcmgenet_wol.c][wol] a été consulté pour la banque d'interruptions et la séparation entre trafic normal et réveil. Le réveil réseau reste hors du pilote actuel. La [référence Linux v6.12][genet-v612] emploie la file 16 et son interruption INTRL2_0. Le commit Linux plus récent privilégie les files numérotées à partir de 0 et INTRL2_1.
- Le DTB officiel déclare une région de 64 Kio, la liaison `rgmii-rxid`, le PHY Clause 22 à l'adresse 1 et les GIC INTID 189 et 190. L'adresse du contrôleur vient de `reg` traduit selon `ranges`. Le pilote utilise la première ligne pour les fins DMA de la file 16. Les autres sources et la seconde banque restent masquées avec une seule file.
- La carte démarre avec la configuration du firmware. Le DTB officiel ne décrit aucun consommateur `clocks` ou `resets` sur ce nœud. NexOS vérifie la révision du cœur, arrête ses moteurs DMA avec délai borné, purge les buffers et réinitialise UniMAC. Les horloges globales, le domaine d'alimentation et les réglages analogiques hors délais RGMII restent sous la responsabilité du firmware. La référence Linux contient des réglages PHY propres aux identifiants des puces. NexOS relève l'identifiant par MDIO et active l'autonégociation via Clause 22 suivant l'état du PHY. Pour le modèle identifié par `0x600d84a0` (hors révision), NexOS vérifie et règle le décalage d'horloge RX et TX via les registres shadow Broadcom pour `rgmii-rxid`. Pour un autre PHY, il conserve les réglages analogiques du firmware. Les LED et les timings restent à qualifier sur carte. [Registres PHY][phy-reg] · [Accès aux registres shadow][phy-lib]
- L'adresse MAC provient du DTB renseigné au démarrage ou des registres UMAC lus avant son reset. Une MAC invalide empêche l'activation. La réception autorise le broadcast, la MAC unicast, les nœuds IPv6 et l'adresse multicast du voisinage IPv6. Le descripteur RX distingue le marqueur multicast des erreurs de trame.
- Les descripteurs TX/RX de la file 16 sont dans le MMIO et occupent trois mots de 32 bits. Le pilote initialise les mots hauts des pointeurs, programme des rafales SCB de 8 propres au BCM2711 et conserve ses pages DMA sous 4 Gio, mappées à l'identique. Le chemin TX nettoie les lignes de cache avant publication. Le chemin RX invalide avant lecture. Après un délai d'arrêt DMA dépassé, les pages restent réservées. Les registres de fin DMA sont acquittés dans l'ISR, tandis que le traitement réseau et la surveillance du lien restent en polling. Le pilote Linux utilise NAPI, plusieurs files, page pools, le DMA API et des fonctions de déchargement matériel absentes de ce chemin NexOS.
- En cas de lien perdu, NexOS coupe RX/TX dans UniMAC et les réactive après une négociation cohérente. DHCP continue de retenter en arrière-plan. Les timings RGMII, les interruptions SPI du GIC, la visibilité DMA et les transitions lien/bail à chaud nécessitent un test physique.

## Inventaire

**PASS** désigne un contrôle effectivement réussi dans le périmètre indiqué. **SIMULÉ** désigne des registres, signaux ou périphériques simulés. **NON TESTÉ** indique l'absence de mesure. Le chemin NexOS précise si un pilote existe, même lorsque son test physique reste ouvert.

| Pilote | Composant, référence officielle et licence de la référence | Fichiers NexOS et intégration | Tests réalisables et limites matérielles |
|---|---|---|---|
| GENET | BCM2711 GENET v5 et UniMAC. [GENET][genet], [en-tête][geneth], [réveil][wol], GPL-2.0-only | `drivers/net/genet.rs`, `drivers/dtb.rs`, `arch/arm64/mmu.rs`, `arch/arm64/exceptions.rs`, `network/mod.rs`. MMIO, reset, file DMA 16, acquittement IRQ0, filtres MAC, lien | SIMULÉ pour les registres et descripteurs, PASS pour les tests DTB hôte. Sur carte, vérifier IRQ, cache DMA et trafic RJ45 réel. |
| PHY et MDIO | UniMAC MDIO v5 et PHY Broadcom externe. [RGMII][bcmmii], [UniMAC MDIO][mdio], [PHY][phy]. GPL-2.0-only ou GPL-2.0-or-later suivant le fichier | `drivers/net/genet.rs`, `drivers/dtb.rs`. Phandle Clause 22, lecture ID, négociation et état du lien | PASS pour le décodage DTB. Vérifier identifiant et révision du PHY, réglages RX/TX et négociation à 100 et 1000 Mbit/s sur carte. |
| UART | Arm PL011, [amba-pl011.c][uart], GPL-2.0-or-later | `drivers/uart/pl011.rs`, `arch/arm64/boards/rpi4/mod.rs`, `config.txt` de la carte. Console polling, PLL/horloge stable fournie par le firmware | PASS pour l'UART PL011 émulé sous QEMU virt. GPIO14/15, horloge 48 MHz et console 115200 8N1 à contrôler sur le Pi. |
| GPIO | GPIO/pinmux BCM2711, [pinctrl-bcm2835.c][gpio], GPL-2.0-or-later, manuel BCM2711 | `arch/arm64/boards/rpi4/mod.rs`. Multiplexage et pulls de GPIO14/15 pour PL011 | Configuration compilée. GPIO générique, événements et autres fonctions alternatives NON TESTÉ. |
| GIC | Arm GICv2, [irq-gic.c][gic], GPL-2.0-only | `drivers/gicv2.rs`, `arch/arm64/exceptions.rs`. PPI, SPI, SGI, acquittement et EOI | PASS sous QEMU virt pour timer et SMP. IRQ BCM2711 et IRQ GENET à tester sur carte. |
| Timers | Arm Generic Timer ARMv8 et compteur, [arm_arch_timer.c][timer], GPL-2.0-only | `arch/arm64/timer.rs`. Timer architectural et ordonnanceur. Aucun pilote du bloc BCM System Timer | PASS sous QEMU virt. Fréquence et interruption physique à qualifier. |
| SD/eMMC | BCM2711 EMMC2 SDHCI, [sdhci-iproc.c][sd], GPL-2.0-only, [sdhci.h][sdh], GPL-2.0-or-later | `drivers/block/sd_emmc2.rs`, `drivers/dtb.rs`, `kernel/main.rs`. Protocole microSD PIO, CSD, lecture et écriture. Support eMMC/MMC et modes UHS absents | SIMULÉ pour SDHCI et blocs, PASS pour FAT32 et persistance sur stockage VirtIO. Horloge réelle, alimentation 3,3 V, lecture et écriture microSD à vérifier. |
| I2C | Broadcom BSC, [i2c-bcm2835.c][i2c], GPL-2.0 | Pilote absent. Dépend de pinmux, pull-up, horloge BSC, récupération bus | NON TESTÉ. |
| SPI | Broadcom SPI0, [spi-bcm2835.c][spi], GPL-2.0-or-later | Pilote absent. Dépend de pinmux, chip-select, horloge et FIFO | NON TESTÉ. |
| USB/xHCI | Contrôleur PCIe BCM2711 et xHCI VL805, [pcie-brcmstb.c][pcie] GPL-2.0-or-later, [xhci-pci.c][xhci] GPL-2.0 | Pilotes absents. Dépendent des fenêtres PCIe, du DMA de la fenêtre entrante, des IRQ et du firmware VL805 | NON TESTÉ. |
| Horloges et reset | CPRMAN et PM BCM2711, [clk-bcm2835.c][clk], GPL-2.0-or-later, DTB et manuel BCM2711 | Horloges globales du firmware. Les pilotes possèdent leurs resets locaux et délais. Gestionnaire général absent | NON TESTÉ sur carte. Relever les horloges UART, EMMC2 et GENET puis qualifier le démarrage à froid. |
| Mailbox | Mailbox VideoCore BCM2835/BCM2711, [bcm2835-mailbox.c][mbox], GPL-2.0 | Pilote absent. Dépend du canal de propriétés et des adresses de buffers vues par VideoCore | NON TESTÉ. |
| Watchdog | PM watchdog BCM2711, [bcm2835_wdt.c][wdt], GPL-2.0-or-later | `kernel/services.rs`, `arch/arm64/mmu.rs`. Armement, rafraîchissement, reset et arrêt via firmware | PASS pour le watchdog logiciel sous QEMU. Watchdog PM et séquence d'arrêt physique NON TESTÉ. |
| Thermique | Capteur thermique BCM2711, [bcm2711_thermal.c][thermal], GPL-2.0-or-later | Pilote absent | NON TESTÉ. |
| PWM | BCM2835 PWM présent sur BCM2711, [pwm-bcm2835.c][pwm], GPL-2.0-or-later | Pilote absent. Dépend des clocks et du pinmux | NON TESTÉ. |
| RNG | BCM2711 RNG200, [iproc-rng200.c][rng], GPL-2.0-only | `drivers/rng_bcm2711.rs`, `security/csprng.rs`. Entropie matérielle pour le CSPRNG | PASS avec VirtIO RNG sur QEMU virt. Entropie et récupération après défaut RNG200 NON TESTÉ sur carte. |

| Pilote | Source vérifiée | Portage réalisé | Tests | Matériel |
|---|---|---|---|---|
| GENET | Oui | Oui, file DMA 16 | SIMULÉ MMIO et IRQ, PASS DTB | NON TESTÉ |
| UART | Oui | Oui, console | PASS QEMU virt | NON TESTÉ |
| GPIO | Oui | Oui, pinmux UART uniquement | NON TESTÉ | NON TESTÉ |
| SD/eMMC | Oui | Oui, microSD PIO uniquement | SIMULÉ SDHCI | NON TESTÉ |
| USB/xHCI | Oui | Non | NON TESTÉ | NON TESTÉ |
| I2C/SPI | Oui | Non | NON TESTÉ | NON TESTÉ |

## Contrôles automatisés

| Contrôle | Commande | Résultat |
|---|---|---|
| Tests hôte, DTB, DHCP et SD/eMMC | `cargo test --manifest-path host-tests/Cargo.toml --target x86_64-unknown-linux-gnu` | PASS, 32 tests; SD/eMMC limité au bus simulé, aucun matériel physique testé |
| Compilation ARM64, ELF W^X, génération SD, FAT32, QEMU virt | `python3 tests/run_all.py` | PASS pour les étapes exécutables localement |
| Registres GENET, filtres MAC, multicast, anneaux, IRQ et SDHCI | Même suite QEMU avec les deux tests internes `self_test_mock` | SIMULÉ, assertions réussies |
| Scénario réseau TAP/PCAP | `NEXOS_REQUIRE_TAP=1 python3 tests/run_all.py` | NON TESTÉ localement, `/dev/net/tun` absent. CI Linux configurée pour en exiger la réussite. |
| PHY, IRQ, bus DMA, UART et microSD physiques | Campagne ci-dessous | NON TESTÉ, carte indisponible |

Le DTB officiel a également été relu directement. Son nœud GENET actif confirme la région de 64 Kio, la liaison RXID, les SPI 157 et 158 et le PHY sur MDIO 1. Pour le noyau exact de cette livraison, QEMU `raspi4b` atteint l’UART, le timer et la MMU. Il signale que GENET et RNG200 sont désactivés dans ce modèle et s’arrête sur `NoHardwareEntropy`. Le test des périphériques physiques reste à effectuer.

## Campagne sur carte

1. Générer et vérifier l'image avec `bash build.sh sd` et `python3 scripts/verify_rpi4_sd.py build/rpi4/nexos-rpi4-sd.img build/rpi4/kernel8.img`. Utiliser une microSD de test. Brancher la console GPIO14/15 à 3,3 V, 115200 8N1.
2. Démarrer avec le câble RJ45 branché et capturer le journal UART complet. Relever version du DTB, MAC, identifiant MDIO, vitesse et duplex, `DHCP ACK` et `ifconfig`. Comparer la MAC avec celle de la carte et vérifier la présence du bail sur le routeur.
3. Vérifier ping de la passerelle, requête HTTPS authentifiée, ARP et trafic multicast IPv6. Capturer sur un port miroir ou un second hôte le DHCP et l'ARP. Débrancher puis rebrancher à chaud. Avec un serveur DHCP de test, raccourcir le bail pour observer le renouvellement et tester le retour à l'état sans IPv4.
4. Tester une rafale RX/TX dépassant 16 descripteurs et une charge prolongée pour observer la rotation des indices et les compteurs d'erreurs. Refaire le test après une négociation à une autre vitesse. Pour certifier l'IRQ, contrôler le signal INTID 189 et son acquittement avec une trace ou un compteur sur carte.
5. Contrôler la capacité microSD et monter FAT32. Tester lecture et écriture sur un fichier de test, synchroniser puis redémarrer et vérifier son empreinte. Documenter les versions du Pi, de l'EEPROM, du firmware, le modèle de carte et chaque résultat PASS, FAIL ou NON TESTÉ.

[soc]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/arch/arm/boot/dts/broadcom/bcm2711.dtsi
[board]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/arch/arm/boot/dts/broadcom/bcm2711-rpi-4-b.dts
[genet]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/net/ethernet/broadcom/genet/bcmgenet.c
[geneth]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/net/ethernet/broadcom/genet/bcmgenet.h
[bcmmii]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/net/ethernet/broadcom/genet/bcmmii.c
[unimac]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/net/ethernet/broadcom/unimac.h
[mdio]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/net/mdio/mdio-bcm-unimac.c
[phy]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/net/phy/broadcom.c
[binding]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/Documentation/devicetree/bindings/net/brcm,bcmgenet.yaml
[wol]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/net/ethernet/broadcom/genet/bcmgenet_wol.c
[uart]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/tty/serial/amba-pl011.c
[gpio]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/pinctrl/bcm/pinctrl-bcm2835.c
[gic]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/irqchip/irq-gic.c
[timer]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/clocksource/arm_arch_timer.c
[sd]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/mmc/host/sdhci-iproc.c
[sdh]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/mmc/host/sdhci.h
[i2c]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/i2c/busses/i2c-bcm2835.c
[spi]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/spi/spi-bcm2835.c
[pcie]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/pci/controller/pcie-brcmstb.c
[xhci]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/usb/host/xhci-pci.c
[clk]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/clk/bcm/clk-bcm2835.c
[mbox]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/mailbox/bcm2835-mailbox.c
[wdt]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/watchdog/bcm2835_wdt.c
[thermal]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/thermal/broadcom/bcm2711_thermal.c
[pwm]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/pwm/pwm-bcm2835.c
[rng]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/char/hw_random/iproc-rng200.c
[linux]: https://github.com/torvalds/linux/tree/13781efe819fdb9a5f5b786f7711214566dde6f0/
[firmware]: https://github.com/raspberrypi/firmware/tree/6f0881cba8bea8ec24956a5718714730e9936ec5/boot
[broadcom-license]: https://github.com/raspberrypi/firmware/blob/6f0881cba8bea8ec24956a5718714730e9936ec5/boot/LICENCE.broadcom
[rpi-docs]: https://github.com/raspberrypi/documentation/tree/dca9d9cedacc285d6376b89a3079dfea04a304d2
[bcm2711]: https://datasheets.raspberrypi.com/bcm2711/bcm2711-peripherals.pdf
[genet-v612]: https://github.com/torvalds/linux/blob/v6.12/drivers/net/ethernet/broadcom/genet/bcmgenet.c
[phy-reg]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/include/linux/brcmphy.h
[phy-lib]: https://github.com/torvalds/linux/blob/13781efe819fdb9a5f5b786f7711214566dde6f0/drivers/net/phy/bcm-phy-lib.c
