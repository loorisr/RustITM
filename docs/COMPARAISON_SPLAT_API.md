# itm-api ou splat-API ?

Comparaison du 12/12/2026 entre itm-api (ce dépôt) et
[splat-API](https://github.com/loorisr/splat-API) (commit `3e233d5`), qui pilote
[Signal-Server](https://github.com/loorisr/Signal-Server) (commit `64a1bb6`). Les mesures de
précision et de temps viennent de [COMPARAISON_SIGNAL_SERVER.md](COMPARAISON_SIGNAL_SERVER.md) :
carte de 100 km autour de Chambéry, 145 MHz, Intel Core Ultra 7 265K.

En résumé : les deux outils donnent des cartes équivalentes, et le modèle ITM ne les départage
pas. Le choix se fait sur les fonctions dont on a besoin.

## Précision

splat-API utilise par défaut l'ITM de Signal-Server (`-pm 1`) avec `-fast 50`. Sur la carte de
Chambéry, à 50 % de temps et de situations, cet ITM est très proche du NTIA ITM v1.3 officiel
(`-pm 13`) :

| Signal-Server, comparé à `-pm 13` | Biais | ≤ 1 dB | ≤ 3 dB | ≤ 6 dB |
|---|---:|---:|---:|---:|
| `-pm 1` | −0,02 dB | 99,9 % | 100,0 % | 100,0 % |
| `-pm 1 -fast 50` | −0,02 dB | 99,2 % | 99,9 % | 100,0 % |

Valeurs en dB entiers (tronqués), 4,12 M pixels.

itm-api calcule le NTIA ITM v1.3 en `double`, à l'identique du code NTIA d'origine. Entre les deux
outils, il reste environ 1,3 dB d'écart moyen sur les liens et 81 % des pixels de la carte à
±3 dB. Cet écart vient surtout de la lecture du MNE (pixel le plus proche dans Signal-Server,
interpolation bilinéaire dans itm-api). Aucune des deux lectures n'est plus juste.

## Fonctions

| | splat-API | itm-api |
|---|---|---|
| Architecture | Serveur Go qui lance le binaire Signal-Server (C++, GDAL), interface Vue | Un seul binaire Rust statique, sans GDAL, interface intégrée |
| API | Compatible Meshtastic Site Planner : `/predict` → `/status` → `/result`, en asynchrone | `/v1/coverage`, `/v1/p2p`, `/v1/elevation`, en synchrone |
| Point à point | Non | Oui : affaiblissement, profil de terrain, zone de Fresnel |
| Sortie des cartes | GeoTIFF RGBA colorisé (une image, pas de valeurs) | PNG, GeoTIFF, JSON, float32 ou int16 brut (les vraies valeurs en dB) |
| Modèles | 13 (ITM, ITWOM, Hata, COST…) | NTIA ITM v1.3 seulement, en `double` |
| Antenne directive | Oui, fichiers `.az`/`.el` | Oui, paramétrique (`tx_antenna`), sans fichiers |
| Hauteur de sursol (clutter) | Oui | Oui (`clutter_height_m`, uniforme) |
| MNE à 30 m (GLO-30) | Oui (`high_resolution`) | Non, GLO-90 seulement |
| Plusieurs couches de couverture | Non vérifié | Oui |
| Rayon maximal par défaut | 100 km | 150 km |

Attention aux valeurs par défaut de splat-API : `time_fraction` vaut 90 %, ce qui donne une
couverture plus pessimiste qu'à 50 %.

## Temps de calcul

| Mode | splat-API (Signal-Server) | itm-api |
|---|---:|---:|
| Rapide (`-fast 50` / `fast: 50`), 20 threads | 0,29 s | 0,30 s |
| Rapide, 1 thread | **2,4 s** | 4,4 s |
| Exact, NTIA v1.3, 20 threads | 1,38 s | **0,77 s** |
| Exact, NTIA v1.3, 1 thread | 21,2 s | **12,2 s** |

Pour splat-API, il faut ajouter le lancement d'un processus par requête et l'écriture du GeoTIFF.

Ces temps datent d'avant le calcul par paquets d'itm-api (voir plus bas). Mesure du 19/12/2026
sur les deux services en ligne, sur le même Intel N100 (4 cœurs) : même carte, mode rapide
(N = 50), requête HTTP complète, médiane de 8 tirs alternés (`scripts/bench_http.py`) :

| Service, format | Temps |
|---|---:|
| itm-api, `geotiff` | **2,08 s** |
| itm-api, `f32` | 2,09 s |
| itm-api, `png` | 2,14 s |
| splat-API, GeoTIFF colorisé | 3,15 s |

itm-api est nettement plus rapide depuis cette mesure, qui n'a pas été refaite sur le N100 :
voir [FAST_MODE.md](FAST_MODE.md#current-version).

## Lequel choisir

- **splat-API** pour du Meshtastic (son API est celle du Site Planner), si on a besoin de
  diagrammes d'antenne mesurés (`.az`/`.el`) ou du MNE à 30 m.
- **itm-api** pour étudier des liens point à point (profil, Fresnel), pour récupérer les valeurs
  numériques des cartes et les traiter ailleurs, pour un serveur sur une petite machine (1,5× plus
  rapide que splat-API sur un Intel N100), ou pour un déploiement simple : un binaire, une image
  Docker `FROM scratch`, rien d'autre à installer.

S'il ne faut en garder qu'un : itm-api pour de la planification radio générale, parce que le point
à point et les vraies valeurs manquent à splat-API ; splat-API si les diagrammes d'antenne réels ou la
compatibilité Meshtastic comptent.

Les deux projets ont été écrits par une IA et ne sont pas validés par des mesures sur le terrain.

## itm-api et l'AVX2

Les temps à 1 et 20 threads ci-dessus datent d'avant le calcul par paquets. Depuis, le mode rapide
(`fast` ≥ 2) calcule Longley-Rice et la variabilité par paquets, en `f32` et en AVX2 quand le
processeur le permet (détection à l'exécution, une seule image Docker). Il est environ deux fois
plus rapide ; la comparaison avec Signal-Server seul n'a pas été refaite. Détails et précision :
[FAST_MODE.md](FAST_MODE.md).

Changer seulement `-C target-cpu` (`x86-64-v3`, `native`) n'apportait rien au mode rapide et
ralentissait le mode exact : le compilateur ne vectorise pas le code de référence, plein de
branches et d'appels à `exp`, `ln` ou `pow`.
