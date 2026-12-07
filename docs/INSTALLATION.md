# NexOS — Installation & Déploiement (`docs/INSTALLATION.md`)

## 1. Déploiement Sous QEMU `virt` (`[TESTÉ (QEMU)]`)

```bash
./build.sh qemu
python3 scripts/mk_test_disk.py build/test_disk.img
./run.sh
```
Paramètres par défaut de `./run.sh` :
- Machine : `virt,gic-version=2,virtualization=on` (teste EL2 → EL1)
- CPU : `cortex-a72`, `-smp 4`, `-m 1024M`
- Réseau SLIRP : redirections `127.0.0.1:18080 -> 10.0.2.15:80` (HTTP) et `127.0.0.1:18443 -> 10.0.2.15:443` (HTTPS TLS 1.3)
- Stockage : `-drive file=build/test_disk.img,if=none,format=raw,id=hd0 -device virtio-blk-device,drive=hd0`

### Premier accès sous QEMU

La console affiche l’invite `nexos#` et, sur un volume neuf, un jeton de configuration à usage unique. Ouvrir `https://127.0.0.1:18443/`, comparer l’empreinte SHA-256 du certificat à celle affichée sur l’UART à la première connexion TLS et saisir le jeton avec un nouveau mot de passe. Les ports redirigés par défaut écoutent uniquement sur l’hôte local.

## 2. Raspberry Pi 4 Model B

Installer Rust avec la cible `aarch64-unknown-none`, les outils de compilation croisée AArch64, Python 3, Node.js 24 et `mtools`. Par défaut, le build télécharge les quatre fichiers depuis la version officielle [raspberrypi/firmware 1.20260915](https://github.com/raspberrypi/firmware/releases/tag/1.20260915), vérifie leurs SHA-256 épinglés et les conserve dans `build/cache/rpi-firmware-1.20260915/`. Une version locale peut être fournie avec `NEXOS_RPI4_FIRMWARE_DIR`; elle doit contenir tous les fichiers requis et être non vide.

```bash
./build.sh sd
python3 scripts/verify_rpi4_sd.py --self-test
python3 scripts/verify_rpi4_sd.py build/rpi4/nexos-rpi4-sd.img build/rpi4/kernel8.img
sha256sum build/rpi4/nexos-rpi4-sd.img
mdir -i build/rpi4/nexos-rpi4-sd.img@@1048576 ::/ ::/overlays
```

Le build vérifie automatiquement l’image, y compris les quatre fichiers de firmware (présence, taille non nulle et en-têtes FDT pour le DTB et l’overlay), les directives AArch64/UART et la correspondance exacte avec le noyau compilé. `mdir` reste disponible pour inspection manuelle. Régénérer l’image pour mettre à jour ensemble le noyau et les fichiers de NexOS Control.

Pour un essai matériel après ces contrôles, choisir **Utiliser une image personnalisée** dans Raspberry Pi Imager, sélectionner le fichier `.img`, puis vérifier la capacité et l’identité de la microSD de test. L’écriture efface le support sélectionné. Attendre la fin de la vérification d’Imager, éjecter la carte et l’insérer dans le Pi hors tension.

Brancher Ethernet sur un réseau de test et connecter un adaptateur UART **3,3 V** en 115200 8N1 avec masse commune et TX/RX croisés. Mettre le Pi sous tension, capturer le journal série et relever l’adresse réseau et le jeton de configuration. Ouvrir `https://<adresse-ip>/control/` et comparer l’empreinte SHA-256 du certificat à celle affichée sur l’UART. Le certificat auto-signé est renouvelé au redémarrage. Le tableau de bord embarqué est aussi disponible à la racine. Après création du compte, vérifier la persistance par redémarrage. Suivre la matrice de l’[essai matériel](HARDWARE_TEST.md) pour valider EEPROM, mémoire, UART, stockage et Ethernet. Le démarrage physique reste à confirmer.

Un modèle NXM compatible peut être copié à la racine de la partition FAT32 sous le nom `MODEL.NXM`. Vérifier le fichier avec `python3 scripts/convert_to_nxm.py --verify /chemin/vers/MODEL.NXM` avant la copie. Confirmer le chargement à la console avec `ai status`, puis vérifier une inférence avec le modèle choisi. Voir le [guide AI Core](AI_CORE_USAGE.md).


### Arrêt depuis NexOS Control

Ouvrir NexOS Control en HTTPS et se connecter avec le compte administrateur. Choisir **Shut down NexOS** et confirmer. Le noyau synchronise le volume monté avant d’accepter la demande. Sur QEMU, l’arrêt utilise PSCI. Sur le Pi 4, le watchdog demande au firmware d’entrer en mode arrêt par la partition spéciale 63. Cette séquence logicielle n’interrompt pas l’alimentation externe du Pi. Vérifier l’arrêt sur la carte avant de retirer la microSD.

Brancher le câble RJ45 avant le démarrage. La section Network présente le lien filaire séparément de l’adresse IP.

### Carte destinée à Qwen2.5-0.5B-Instruct

Le fichier NXM Q8_0 validé mesure 557 883 516 octets. Générer une image de 640 Mio pour disposer de l’espace nécessaire, puis copier le modèle vérifié sur l’image avant de la flasher. La procédure utilise `mtools` et laisse le modèle sous le nom attendu par l’auto-chargement.

```bash
NEXOS_RPI4_SIZE_MIB=640 ./build.sh sd
python3 scripts/convert_to_nxm.py --verify /chemin/vers/MODEL.NXM
mcopy -i build/rpi4/nexos-rpi4-sd.img@@1048576 /chemin/vers/MODEL.NXM ::/MODEL.NXM
python3 scripts/verify_rpi4_sd.py build/rpi4/nexos-rpi4-sd.img build/rpi4/kernel8.img
sha256sum build/rpi4/nexos-rpi4-sd.img
```
