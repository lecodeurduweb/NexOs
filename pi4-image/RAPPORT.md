# NexOS — validation de l’image Raspberry Pi 4 Model B

## Audit et corrections

Les deux branches distantes finalisation/nexos-complete et fix/genet-rpi4-dhcp pointaient initialement sur 07683ede04ae41a7cb3e55b1ab5b1693bb608ecb. La PR #8 pointait sur 13a69679053fe225f86a0ce83a60ec1694af1e05 dans copilot/fixgenet-rpi4-dhcp. La copie de travail initiale était propre. La PR #8 cible désormais la branche de finalisation. [PR #8](https://github.com/lecodeurduweb/NexOs/pull/8)

- Image SD. La base acceptait l’absence du firmware. La PR a rendu les fichiers obligatoires. Cette livraison impose le SHA-256 même au répertoire local et vérifie les quatre fichiers après insertion dans FAT32. Les configurations conflictuelles sont rejetées avant le remplacement atomique de l’image. Deux générations depuis les mêmes entrées sont identiques octet pour octet.
- Boot. PL011 sur GPIO14/15, 115200 8N1. Les entrées ELF sont 0x10000000000 pour init, 0x40080000 pour QEMU et 0x80000 pour Pi. Les symboles d’entrée et W^X sont vérifiés.
- GENET. La PR apporte la résolution du phandle PHY. Le DTB officiel décrit /scb/ethernet@7d580000, une région de 0x10000 octets, rgmii-rxid et le PHY MDIO 1. Le pilote utilise la taille du DTB, traite les erreurs MDIO, attend l’autonégociation et programme la vitesse et le duplex négociés. RX distingue anneau vide, paquet, rejet et faute matérielle.
- DMA. Descripteurs de trois mots, écritures MMIO 32 bits, publication avant l’indice producteur, barrières et maintien du cache. Les allocations sont restreintes sous 4 Gio. Le timing RGMII, les transactions DMA et la cohérence cache restent à qualifier sur la carte de 8 Go. [Référence GENET](https://github.com/torvalds/linux/tree/master/drivers/net/ethernet/broadcom/genet)
- DHCP. Vérification du XID, de la MAC et des options. Le client retransmet, renouvelle avec T1, effectue un rebinding à T2 et retire l’IPv4 à expiration. Si DHCP échoue, le noyau continue à fonctionner et la découverte se poursuit. L’adresse 10.77.0.2 appartient au scénario TAP.
- CI. Un segment ELF W+X fait échouer le contrôle. Le workflow publie les journaux de diagnostic séparément de l’image vérifiée.

## Image produite

NexOS-RPi4-8GB-latest.img occupe **671 088 640 octets**, générés depuis 89bccfff427895b6ba854a0e50d289aeb0e6139c. L’archive occupe **2 416 765 octets**. La carte cible dispose de 8 Go de RAM, l’image disque occupe 640 Mio.

Firmware officiel Raspberry Pi 1.20260915, commit 6f0881cba8bea8ec24956a5718714730e9936ec5. Fichiers embarqués et hachés : start4.elf, fixup4.dat, bcm2711-rpi-4-b.dtb et overlays/disable-bt.dtbo. La partition commence au LBA 2048 et possède 163 260 clusters FAT32. Le noyau ARM64 fait 606 952 octets. [Firmware officiel](https://github.com/raspberrypi/firmware/tree/6f0881cba8bea8ec24956a5718714730e9936ec5/boot)

dcad585d18a24e031bc6a59224e5d5e98217aeeac7c683a947998e917d5a88b8  NexOS-RPi4-8GB-latest.img
c96cfa7ec7cf23ebe834896e86df54e307986b0aade8f619eb60ebbd67b88556  NexOS-RPi4-8GB-latest.img.gz

## Résultats locaux

- Les cibles QEMU AArch64 et Pi 4 compilent et bash scripts/verify_elf.sh passe pour les trois ELF.
- 27 tests Rust et 19 tests Python passent, dont 8 tests SD. Les tests SD utilisent des fixtures de firmware, puis l’image de livraison est contrôlée avec les vrais fichiers officiels.
- python3 tests/run_all.py passe localement pour les étapes utilisables. Le runner local ne fournit pas TAP. GitHub exécute le même scénario avec TAP obligatoire.
- verify_rpi4_sd.py et fsck.fat -n passent. Les fichiers de NexOS Control extraits correspondent au bundle.
- scripts/test_real_ai_model.py passe. TinyLlama stories260K converti occupe 320 143 octets sur disque et rapporte 1 118 276 octets actifs. Les services web sont prêts en 0,9 s, chargement du modèle compris. La conversation produit 24 jetons en 216 ms, environ 111 jetons/s côté requête. La sortie est un court texte de qualité limitée. L’inférence directe a également produit du texte. Les poids sont à installer séparément sur l’image livrée.
- QEMU raspi4b avec le DTB officiel passe l’UART, le timer et la MMU. Il s’arrête ensuite sur NoHardwareEntropy, car l’émulateur désactive RNG200. Aucune conclusion matérielle ne découle de cet essai.

## Flashage et qualification

1. Vérifier la somme de l’archive, puis décompresser avec gzip -dk NexOS-RPi4-8GB-latest.img.gz. Vérifier également la somme de l’image brute.
2. Dans Raspberry Pi Imager, choisir **Utiliser une image personnalisée**, sélectionner le .img et confirmer l’identité de la microSD de test. L’écriture efface le support sélectionné.
3. Brancher le Pi sur la Livebox par RJ45. Connecter un adaptateur UART 3,3 V à GPIO14/GPIO15 avec masse commune et TX/RX croisés. Ouvrir la console à 115200 8N1 et alimenter le Pi.
4. Capturer le journal. Vérifier la RAM découverte, GENET et le PHY, la vitesse et le duplex, puis la ligne DHCP ACK. Exécuter ifconfig puis ping vers l’IP de la Livebox. Comparer l’adresse attribuée à celle de la Livebox.
5. Ouvrir NexOS Control en HTTPS et vérifier l’empreinte TLS annoncée par l’UART. Confirmer le chargement du modèle séparé avec ai status et mesurer la vitesse d’inférence sur la carte.

## Fichiers modifiés depuis la base

- .github/workflows/ai-core-memory.yml
- .github/workflows/ci.yml
- AUDIT.md
- BUILD.md
- HARDWARE_VALIDATION.md
- STATUS.md
- arch/arm64/boards/rpi4/config.txt
- arch/arm64/mmu.rs
- build.sh
- docs/HARDWARE_TEST.md
- docs/INSTALLATION.md
- docs/NETWORK.md
- drivers/dtb.rs
- drivers/net/genet.rs
- drivers/net/mod.rs
- host-tests/src/lib.rs
- host-tests/tests/dtb_phy.rs
- network/dhcp.rs
- network/mod.rs
- network/tcp.rs
- scripts/mk_rpi4_sd.py
- scripts/rpi4_firmware.py
- scripts/test_stage11_net.py
- scripts/verify_elf.sh
- scripts/verify_rpi4_sd.py
- tests/test_rpi4_sd.py

## Reproduction des contrôles

Depuis le dépôt, avec la cible Rust `aarch64-unknown-none`, les outils AArch64 GNU, QEMU, `mtools` et `dosfstools` disponibles :

```sh
bash build.sh qemu
NEXOS_RPI4_SIZE_MIB=640 bash build.sh sd
bash scripts/verify_elf.sh
cargo test --manifest-path host-tests/Cargo.toml
python3 -m unittest discover -s tests -p 'test_*.py' -v
python3 scripts/verify_rpi4_sd.py --self-test
python3 scripts/verify_rpi4_sd.py build/rpi4/nexos-rpi4-sd.img build/rpi4/kernel8.img
dd if=build/rpi4/nexos-rpi4-sd.img of=/tmp/nexos-boot.fat bs=1M skip=1 conv=sparse status=none
fsck.fat -n /tmp/nexos-boot.fat
python3 tests/run_all.py
python3 scripts/test_real_ai_model.py
python3 scripts/test_real_qwen_model.py
```

Les tests QEMU qui exigent TAP doivent être exécutés avec `NEXOS_REQUIRE_TAP=1` sur un hôte disposant de `/dev/net/tun`. Les temps de QEMU évoluent fortement avec l’hôte et l’émulation et ne sont pas des mesures du Pi.

Après téléchargement de l’archive et du fichier SHA256SUMS dans le même répertoire :

```sh
gzip -dk NexOS-RPi4-8GB-latest.img.gz
sha256sum -c SHA256SUMS
```

L’exécution dédiée de l’AI Core sur le SHA source est verte. Elle valide la saturation mémoire et le rollback d’allocation sous QEMU. [AI Core Memory Validation](https://github.com/lecodeurduweb/NexOs/actions/runs/47860243210)

## Intégration GitHub et verdict

La PR #8 est fusionnée dans finalisation/nexos-complete au SHA 5fa0689b6f35eaaa1f09d1bc9f538cf2a13f5116. Les trois commits ajoutés à la PR sont 21c2065 (firmware et image), f5ba04e (GENET et DHCP), 89bccff (diagnostic PHY et validation Livebox). La branche fix/genet-rpi4-dhcp est restée sur 07683ede. [PR fusionnée](https://github.com/lecodeurduweb/NexOs/pull/8)

Tous les jobs de la CI de la PR sont verts. Les contrôles incluent le scénario réseau TAP obligatoire, les tests hôte et Python, NexOS Control, les deux cibles ARM64, W^X, FAT32, la génération SD et les deux modèles préentraînés. Le push du merge déclenche une exécution distincte. [CI de la PR](https://github.com/lecodeurduweb/NexOs/actions/runs/47859242907) · [CI de la branche de finalisation](https://github.com/lecodeurduweb/NexOs/actions/runs/47864044719)

Qwen2.5-0.5B-Instruct Q8_0 a chargé un NXM de 557 883 516 octets et rapporté 691 705 656 octets de RAM pour le modèle. Les services administratifs étaient prêts en 84 s avec le modèle intégré au démarrage QEMU. Le premier échange a produit 8 jetons en 223,034 s, environ 0,036 jeton/s avec traitement du contexte. La relance dans la même conversation a produit 4 jetons en 349,867 s. Le test vérifie l’usage du contexte, le déchargement et le rechargement du modèle. La qualité a été évaluée sur un échange court et les débits concernent le runner QEMU.

**IMAGE SD VALIDÉE.** Le démarrage réel sur Raspberry Pi 4 8 Go, le lien Ethernet GENET, le DHCP Livebox et les performances de l’AI Core sur carte restent à mesurer.
