# NexOS Pi 4 — image 07683ed

Branche `finalisation/nexos-complete`, SHA `07683ede04ae41a7cb3e55b1ab5b1693bb608ecb`.

L’image de 640 Mio contient le firmware de démarrage du Pi 4 et NexOS Control. Le noyau et les données embarquées ont été comparés aux fichiers de compilation. Le vérificateur de NexOS et `fsck.fat -n` ont réussi.

1. Vérifier `sha256sum -c SHA256SUMS`, puis décompresser avec `gzip -dk nexos-pi4-rj45-07683ed.img.gz`.
2. Dans Raspberry Pi Imager, choisir **Utiliser une image personnalisée** et sélectionner le fichier `.img`. Confirmer la microSD de test. L’écriture efface le support choisi.
3. Démarrer avec Ethernet et la console UART à 115200 8N1. Relever l’IP et le jeton de première configuration. Ouvrir `https://<IP>/control/` et vérifier l’empreinte TLS annoncée sur l’UART.
4. Se connecter avec le compte administrateur, choisir **Shut down NexOS** et confirmer. Attendre la confirmation et vérifier que le Pi a terminé l’arrêt avant de manipuler la carte SD.

Le bouton et l’arrêt ont été vérifiés avec Chromium et QEMU `virt`. Sous QEMU, le lien VirtIO a suivi la séquence connecté, déconnecté, reconnecté. Le chemin BCM2711 demande au firmware d’entrer en mode arrêt au moyen du watchdog. Sa validation sur un Pi 4 physique reste à effectuer.

Cette image utilise Ethernet pour l’administration. La préparation du hotspot de secours a été retirée du noyau et de NexOS Control.

[Exécution GitHub Actions](https://github.com/lecodeurduweb/NexOs/actions/runs/47683351863)
