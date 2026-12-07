# NexOS — Pile Réseau & TLS 1.3 (`docs/NETWORK.md`)

NexOS implémente une pile réseau **100 % indépendante** en Rust `no_std` (`network/`), sans dépendance Linux, `smoltcp`, `OpenSSL` ou `mbedTLS`.

## 1. Pilotes Réseau
- **QEMU `virt` (`[TESTÉ (QEMU)]`)** : `drivers/virtio/net.rs` (VirtIO-Net v1 MMIO, anneaux RX/TX DMA, MAC détectée dynamiquement).
- **Raspberry Pi 4 (`[MOCK MMIO sous QEMU]` / `[COMPILÉ / NON TESTÉ SUR MATÉRIEL]`)** : `drivers/net/genet.rs` (BCM2711 GENET v5 UniMAC/RDMA/TDMA validé par simulation MMIO déterministe au démarrage ; non testé sur Ethernet physique Pi 4).

## 2. Protocoles Implémentés & Testés
- **Liaison & ARP** : Ethernet II (`0x0800`, `0x0806`, `0x86DD`), ARP avec validation MAC unicast, filtrage anti-spoofing hors sous-réseau et file d'attente de paquets en attente de résolution.
- **IPv4 & Configuration** : DHCPv4 (`Discover → Offer → Request → Ack`, IP `10.0.2.15` sous QEMU SLIRP). Sans bail DHCP valide, NexOS laisse IPv4 non configuré; aucun repli vers une adresse fixe non vérifiée n'est appliqué. Le test TAP fournit un serveur DHCP de test.
- **IPv6 & ICMPv6 (`network/ipv6.rs`)** : Adresse Link-Local `fe80::/64` dérivée EUI-64 (`fe80:0:0:0:5054:ff:fe12:3456`), Neighbor Discovery (NS/NA) et Echo ICMPv6 auto-testés.
- **ICMPv4, UDP, DNS** : Echo Request/Reply (ping bidirectionnel mesuré), résolveur DNS RFC 1035 (`UDP/53`, vérifié contre serveur UDP hôte).
- **TCP (`network/tcp.rs`)** : Automate complet `Listen`/`SynReceived`/`Established`/`FinWait`/`CloseWait`/`Closed`, gestion fenêtre/ACK/retransmission et `RST` immédiat sur ports fermés (`:9999`).
- **TLS 1.3 (`network/tls.rs`)** : RFC 8446 pur Rust :
  - Suite négociée et vérifiée par client OpenSSL Python `ssl` (`TLSv1.3`): **`TLS_CHACHA20_POLY1305_SHA256`**.
  - Échange de clés éphémères **X25519** (RFC 7748).
  - Signature serveur **Ed25519** (RFC 8032) + certificat X.509 DER auto-généré par démarrage.
  - Dérivation de clés **HKDF-SHA256** (vecteur RFC 5869 vérifié au boot).
  - Vecteurs cryptographiques (`SHA-512`, `HKDF`, `ChaCha20-Poly1305`, `X25519`, `Ed25519`) auto-testés à chaque démarrage.

## 3. Services Réseau Exposés
- `TCP :7070` : Démon Echo diagnostic (`[TESTÉ (QEMU)]` sur TAP).
- `TCP :80` : Serveur d'administration Web HTTP/1.1 authentifié (`[TESTÉ (QEMU)]`).
- `TCP :443` : Serveur d'administration Web HTTPS **TLS 1.3** (`/api/v1/*`, `[TESTÉ (QEMU)]`).


## Qualification Ethernet sur Livebox

Démarrer avec le câble RJ45 branché et capturer l’UART PL011 à 115200 8N1.
Relever la ligne GENET, l’adresse PHY et la négociation de vitesse et duplex.
La ligne `DHCP ACK` indique le serveur, l’IPv4, la passerelle, le DNS et la
durée du bail. La commande `ifconfig` expose aussi les compteurs RX, trames
rejetées et erreurs. Vérifier l’adresse obtenue dans la liste des équipements
de la Livebox, puis utiliser `ping <passerelle>` et ouvrir Control en HTTPS.

Débrancher le câble et vérifier que le noyau reste disponible sur l’UART.
Reconnecter le câble, vérifier la négociation, le rétablissement du trafic
et le bail. Le client renouvelle le bail en unicast, puis le recherche en
diffusion à T2 et retire l’IPv4 à expiration. Une négociation inactive peut
laisser l’IPv4 à `0.0.0.0` pendant que la découverte se poursuit. `10.77.0.2`
est une adresse du scénario de test TAP.

Les tests QEMU couvrent la pile et VirtIO. Les tests GENET en mémoire couvrent
le code des registres et des anneaux. L’horloge, le PHY, RGMII et le DMA
effectifs sur BCM2711 doivent être qualifiés sur la carte.
