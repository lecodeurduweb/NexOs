# NexOS Store

Le Store est intégré au tableau de bord servi par le noyau. Il installe des workflows NXF1 de diagnostic dans le système de fichiers de la carte. Le code des applications et le compilateur JSON résident dans [app-NexOs](https://github.com/lecodeurduweb/app-NexOs).

## Utilisation

1. Compiler NexOS avec `./build.sh all` et les prérequis de [BUILD.md](BUILD.md). Cargo récupère la bibliothèque RustCrypto p256 et ses dépendances no_std au premier build.
2. Prévoir un volume FAT32 monté sur /disk et une console UART. Pour un nouveau test QEMU uniquement, créer une image avec `python3 scripts/mk_test_disk.py build/test_disk.img`. Cette commande écrase une image existante. Démarrer avec `./run.sh`.
3. Ouvrir le tableau de bord HTTPS de la carte ou https://127.0.0.1:18443/ sous QEMU. Utiliser un réseau de confiance et vérifier l’identité du serveur. NexOS crée un certificat autosigné au démarrage. Provisionner le premier compte avec le jeton UART si nécessaire.
4. Se connecter comme administrateur, ouvrir **Store**, puis **Installer** et **Lancer**. Lire la sortie sur UART. **Actualiser** recharge le catalogue. **Mettre à jour** remplace le paquet si son empreinte a changé. **Désinstaller** demande confirmation.
5. Pour lancer le diagnostic système installé sans navigateur, taper `n8n /disk/NX000001.NXF`. Pour le répéter toutes les minutes, utiliser `n8n every 60 /disk/NX000001.NXF` puis `n8n stop` pour arrêter le minuteur.

## Fonctionnement

Le navigateur récupère [le catalogue](https://raw.githubusercontent.com/lecodeurduweb/app-NexOs/main/store/catalog.json) et les paquets sur GitHub sans envoyer le jeton NexOS ni le référent. Seul le navigateur a besoin d’Internet. Si GitHub est indisponible, les paquets locaux restent visibles par identifiant. Le navigateur doit toujours pouvoir joindre la carte.

Le noyau limite les noms à NX suivi de six chiffres non tous nuls, avec extension .NXF, et les paquets à 4 095 octets. Réserver ces noms aux applications. Il vérifie l’en-tête, le CRC32 et la concordance SHA-256 avec le catalogue transmis par l’administrateur. Ces empreintes ne constituent pas une signature. Un administrateur peut aussi fournir son propre paquet. La confiance dépend des droits d’écriture GitHub et du poste administrateur.

Les routes HTTPS exigent PERM_WRITE_VFS. GET /api/v1/store renvoie les empreintes locales. Les POST install, run et remove sous ce chemin prennent id et l’empreinte previous pour un fichier existant. L’installation reçoit les octets bruts et sha256. Une réponse 202 confirme la mise en file. Le shell EL0 dépile une demande à la fois lorsqu’il est disponible, valide les instructions et exécute uniquement les opérations prévues. Laisser le shell ouvert, sans saisie en cours. Les demandes en attente et le minuteur ne survivent pas au redémarrage. Les applications installées sont persistantes.

Ce format gère un sous-ensemble des workflows n8n. Le serveur Node.js, les extensions npm et l’éditeur officiel nécessitent encore un hôte externe. Voir le [guide des workflows](https://github.com/lecodeurduweb/app-NexOs/blob/main/n8n/README.md). Ne pas appliquer l’ancien correctif à cette version de NexOS.

## Vérification

Placer les deux dépôts côte à côte. Après compilation, exécuter `python3 -B scripts/test_store.py ../app-NexOs/store`. Le test utilise une image temporaire sous QEMU, les ports locaux 18080 et 18443 et un compte éphémère. Il vérifie le refus des paquets dégradés, l’installation HTTPS, l’exécution EL0, le redémarrage, la mise à jour et la suppression. La confiance TLS du test est désactivée uniquement pour le simulateur local.
