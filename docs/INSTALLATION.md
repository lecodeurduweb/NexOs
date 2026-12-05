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

### Accès Admin Après Boot (~0.8–1.5 s)
- Console série UART : prompt `nexos#` (shell EL0).
- Web Admin TLS 1.3 : `curl -k https://127.0.0.1:18443/api/v1/system -u admin:nexos-admin-2026`
- *(Modifier les comptes par défaut via `POST /api/v1/users` / rotation avant toute exposition réseau.)*

## 2. Préparation Carte SD pour Raspberry Pi 4 (`[COMPILÉ / NON TESTÉ SUR MATÉRIEL]`)

> **Avertissement** : `kernel8.img` et `config.txt` n'ont **pas encore été démarrés sur un Raspberry Pi 4 physique**. Suivez impérativement [`HARDWARE_TEST.md`](HARDWARE_TEST.md) avec un adaptateur USB-UART 3.3 V lors du premier essai.

1. Formater la première partition de la carte microSD (table MBR, type `0x0c`) en FAT32.
2. Copier les fichiers officiels du firmware Raspberry Pi 4 (`start4.elf`, `fixup4.dat`, `bcm2711-rpi-4-b.dtb`, `overlays/disable-bt.dtbo`).
3. Compiler et copier NexOS :
   ```bash
   ./build.sh rpi4
   cp build/rpi4/kernel8.img /mnt/sd/kernel8.img
   cp build/rpi4/config.txt  /mnt/sd/config.txt
   ```
4. Optionnel : copier un modèle `.nxm` v1 à la racine FAT32 sous le nom `MODEL.NXM` (chargement automatique au démarrage lorsque `/disk` est monté).

Pour assembler l’image en une seule commande avec un répertoire local de
firmware et un modèle compatible, installer `mtools` sur la machine de
compilation, puis lancer :

```bash
NEXOS_RPI4_FIRMWARE_DIR=/chemin/firmware/boot \
NEXOS_RPI4_MODEL=/chemin/assistant.nxm ./build.sh sd
```

Le répertoire doit contenir `start4.elf`, `fixup4.dat`,
`bcm2711-rpi-4-b.dtb` et `overlays/disable-bt.dtbo`. L’image FAT32 de 64 Mio
intègre les fichiers fournis et vérifie le CRC-32 du modèle. La vérification
du format ne garantit ni la qualité du dialogue ni que le modèle entre
dans le budget mémoire du moteur embarqué.

## 3. Intégrer une application EL0 ou mettre à jour le système

NexOS Control peut aider à préparer et expliquer les changements. L’application
est intégrée à l’image au moment de la compilation. Le shell existant expose
ensuite la commande `app [arguments]`. L’application tourne en EL0.

Enregistrer une application C freestanding locale qui implémente
`userspace/nexos_app.h`, par exemple :

```c
#include "nexos_app.h"

void nexos_app_main(const char *args, void (*write_text)(const char *)) {
    write_text("Bonjour NexOS\n");
    if (*args) {
        write_text(args);
        write_text("\n");
    }
}
```

Compiler et vérifier en QEMU, puis générer l’image à déployer :

```bash
NEXOS_APP_SOURCE=/chemin/application.c ./build.sh qemu
./run.sh
# Dans le shell NexOS, saisir : app test
NEXOS_APP_SOURCE=/chemin/application.c ./build.sh sd
```

Pour une modification complète, appliquer les changements relus dans les
sources du noyau ou des pilotes, puis suivre le même cycle de compilation et
de vérification. La cible `sd` recompile le noyau avant de produire
`build/rpi4/nexos-rpi4-sd.img`. Conserver l’image actuelle pour revenir en arrière,
puis déployer l’image approuvée selon la procédure Raspberry Pi ci-dessus.

## 4. Entretien du premier démarrage

Sur PC, tablette ou téléphone, ouvrir dans le navigateur l’adresse du Pi qui
exécute NexOS. Après avoir créé le compte administrateur avec le jeton affiché
sur l’UART, ouvrir la session. Le moteur IA du Pi génère sept questions en
français sur le serveur, ses utilisateurs, les applications, les sauvegardes
et les préférences d’administration. La réponse précédente sert de contexte
à la question suivante. L’entretien requiert un modèle `.nxm` compatible
capable de générer des questions pertinentes en français.

Si le modèle est indisponible, utiliser **Plus tard**, charger le modèle
dans **Assistant IA**, puis sélectionner **Reprendre la première configuration**.
Le récapitulatif est temporaire dans le navigateur. Terminer l’entretien écrit
sur le disque du Pi un marqueur de fin, valable pour tous les navigateurs.
Les réponses ne sont pas conservées sur le disque et ne modifient aucun
paramètre automatiquement.

## 5. Installer une petite application sans reflasher

Compiler un paquet autonome à partir d’un fichier C local relu :

```bash
NEXOS_APP_SOURCE=/chemin/application.c ./build.sh app
```

Le fichier produit est `build/userspace/APP.NAP`. Dans la console embarquée,
ouvrir **Applications**, choisir le paquet, puis cliquer sur **Installer**.
Le paquet est enregistré sur le disque et reste disponible après redémarrage.
**Lancer APP.NAP** crée un processus EL0. Sa sortie est visible sur l’UART.

Ce premier format est limité à 2 Kio par paquet. Le processus dispose des
appels système de sortie série, d’attente, de durée d’activité et de fin de
processus. Il ne dispose pas des appels de modification du disque, de
l’alimentation ou du réseau. Les applications réseau et les programmes plus
gros demandent un format et une politique d’accès adaptés.

## 6. Recherche GitHub depuis le Pi

La recherche publique de dépôts s’effectue dans **Assistant IA**. NexOS
envoie uniquement les mots-clés saisis à `api.github.com`, via un client
HTTPS embarqué qui vérifie la clé du serveur et sa signature. Les
conversations et identifiants NexOS restent sur le réseau local.

NexOS utilise une empreinte de clé publique SHA-256 fournie par
l’administrateur. Depuis une machine de confiance ayant un accès direct à
GitHub et ses autorités de certification à jour, préparer l’empreinte :

```bash
set -o pipefail
openssl s_client -connect api.github.com:443 -servername api.github.com \
  -verify_hostname api.github.com -verify_return_error </dev/null |
openssl x509 -pubkey -noout |
openssl pkey -pubin -outform DER |
openssl dgst -sha256 -r | cut -d' ' -f1 > GITHUB.PIN
```

Vérifier que le certificat obtenu vient de GitHub et de sa chaîne publique,
puis copier `GITHUB.PIN` à la racine FAT32 de la microSD. Si GitHub change
de clé, vérifier à nouveau son identité avant de remplacer l’empreinte.
La console affiche les dépôts utiles à examiner pour une installation
locale. L’installation d’un paquet `.NAP` reste une action de l’administrateur.
