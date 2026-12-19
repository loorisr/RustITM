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
| Sortie des cartes | GeoTIFF RGBA colorisé (une image, pas de valeurs) | PNG, GeoTIFF, JSON ou float32 brut (les vraies valeurs en dB) |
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

## Lequel choisir

- **splat-API** pour du Meshtastic (son API est celle du Site Planner), si on a besoin de
  diagrammes d'antenne mesurés (`.az`/`.el`) ou du MNE à 30 m, ou pour un serveur sur une petite machine :
  sur un Intel N100 à 4 cœurs, le `-fast` de Signal-Server est environ 1,9× plus rapide par cœur.
- **itm-api** pour étudier des liens point à point (profil, Fresnel), pour récupérer les valeurs
  numériques des cartes et les traiter ailleurs, ou pour un déploiement simple : un binaire, une
  image Docker `FROM scratch`, rien d'autre à installer.

S'il ne faut en garder qu'un : itm-api pour de la planification radio générale, parce que le point
à point et les vraies valeurs manquent à splat-API ; splat-API si les diagrammes d'antenne réels ou la
compatibilité Meshtastic comptent.

Les deux projets ont été écrits par une IA et ne sont pas validés par des mesures sur le terrain.

## itm-api et l'AVX2

itm-api peut utiliser l'AVX2, mais pas en changeant seulement les options de compilation.

Aujourd'hui, le binaire est compilé pour un x86-64 générique (SSE2) : aucun `target-cpu`, aucune
instruction SIMD explicite. Activer l'AVX2 à la compilation ne change rien au mode rapide (une
seule exécution par cible, 1 thread, carte de Chambéry) :

| `-C target-cpu` | Exact | `fast: 50` |
|---|---:|---:|
| `x86-64` (actuel) | 12,13 s | 4,39 s |
| `x86-64-v3` (AVX2, FMA) | 14,16 s | 4,34 s |
| `native` | 14,18 s | 4,32 s |

Le mode exact est même plus lent sur cette mesure. L'écart n'a pas été analysé.

Le compilateur ne vectorise pas ce code tout seul. En mode rapide, presque tout le temps restant
est passé dans Longley-Rice et la variabilité : environ 1 µs par pixel (4,47 M appels, soit
environ 4,4 s sur un thread). Ce calcul se fait pixel par pixel, avec des branches (choix du mode
de propagation) et des appels à `exp`, `ln`, `sqrt` ou `atan`, que le compilateur ne regroupe pas
en instructions SIMD.

Signal-Server gagne son facteur 1,9 en réécrivant ce calcul (`lrprop`) pour traiter 8 pixels à la
fois, avec des intrinsèques AVX2 et les fonctions vectorielles de la glibc (`libmvec`). Pour faire
de même dans itm-api, il faudrait :

1. **Regrouper les pixels** : en mode rapide, évaluer les points d'une radiale par paquets de 8
   (ou 4 en `f64`, la largeur d'un registre AVX2), avec les données rangées par champ et non par
   pixel.
2. **Écrire le calcul en SIMD** : avec `std::arch` (intrinsèques AVX2) ou une bibliothèque comme
   `wide`, et traiter les branches par masques (calculer les deux cas et choisir).
3. **Fournir des fonctions mathématiques vectorielles** : Rust n'a pas d'équivalent de `libmvec`,
   et l'image statique (musl) non plus. Il faudrait des approximations polynomiales (ou un portage
   de SLEEF). Les résultats ne seraient plus identiques au bit près au code NTIA, ce qui est
   acceptable en mode rapide seulement ; le mode exact garderait le code de référence.
4. **Choisir le code à l'exécution** : détecter l'AVX2 avec `is_x86_feature_detected!` (ou le
   crate `multiversion`) et garder le code scalaire sinon, pour que l'image Docker générique reste
   utilisable sur tous les x86-64. Signal-Server publie à la place une image distincte pour le
   N100.

Gain possible : s'approcher des 2,4 s de Signal-Server sur un thread, contre 4,4 s aujourd'hui.
Ce gain n'a pas été mesuré.
