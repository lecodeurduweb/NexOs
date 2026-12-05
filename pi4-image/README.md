Image de test pour le Raspberry Pi 4 Model B. Le ZIP contient une image disque de 64 Mio avec le noyau NexOS ARM64, la console embarquée et le firmware Raspberry Pi. L’image cible un Pi 4 de 8 Go. Le premier démarrage sur matériel physique reste à vérifier.

Dans Raspberry Pi Imager, sélectionner le ZIP avec « Utiliser une image personnalisée », puis choisir une microSD de test. L’écriture efface le support sélectionné. Connecter le Pi en Ethernet et lire le jeton de première configuration sur la console série UART.

L’image n’inclut aucun poids de modèle de conversation ni empreinte publique GitHub. Ajouter un modèle .nxm compatible à la partition FAT32 pour activer l’IA embarquée. La procédure de configuration de GITHUB.PIN figure dans le guide d’installation.

Vérifications effectuées : compilation des deux cibles ARM64, suite principale sous QEMU virt, vérification FAT32, relecture des fichiers embarqués et comparaison SHA-256. Le test TAP/PCAP a été ignoré par manque d’interface TAP. La recherche native a été testée en ARM64 émulé contre un serveur TLS local et avec une empreinte erronée. L’accès direct à GitHub et le démarrage physique restent à vérifier.

Le firmware Raspberry Pi est distribué sous le fichier LICENCE.broadcom joint.
