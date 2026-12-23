# Pistes pour accélérer les cartes de couverture

État au 23/12/2026. Cible : Intel N100 (4 cœurs E, AVX2). Les mesures viennent de **4 cœurs E
d'un Core Ultra 7 265K**, pas d'un vrai N100 : retenir les rapports, pas les millisecondes.

Carte de référence, sauf mention contraire : GLO-90, 45,5° N 6,0° E, rayon 100 km, 145 MHz,
émetteur 30 m, récepteur 2 m, `interp: nearest`. Les écarts sont mesurés par rapport au mode
exact.

## Fait

| Piste | Modes | Effet |
|---|---|---|
| Fin du calcul par paquets `f32` (AVX2) aussi pour `fast 1` | `fast 1` | −16 % de temps |
| Sinus et cosinus calculés une fois par ligne, colonne, pas et radiale | tous | −2 à −6 %, identique au bit près |
| Distance d'horizon directe au lieu de `repeated_sub` | `fast` ≥ 2 | −30 % |
| Position exacte tous les 16 points, azimut des pixels vectorisé | `fast` ≥ 2 | −6 à −7 % |
| Enveloppe des horizons reconstruite à 2 % d'écart de courbure (0,4 % avant) | `fast` ≥ 2 | −4 à −5 % |
| Ns et γe recalculés quand la hauteur moyenne bouge de 20 m | `fast` ≥ 2 | −3 à −4 % |
| Relief lu par segments de 16 points | `fast` ≥ 2 | environ −10 % |
| Horizons simplifiés dans le calcul des ancres de Δh | `fast` ≥ 2 | environ −7 % |
| Ancres de Δh partagées entre radiales voisines (une sur 8 dès N = 20) | `fast` ≥ 5 | −15 % pour `fast 50` |

Les trois dernières lignes rendent un pas court presque gratuit, d'où le nouveau défaut
`fast: true` = 20 au lieu de 50. Cartes de 100 km sur 4 cœurs E :

| | Temps | Écart moyen | ≤ 3 dB | > 6 dB |
|---|---:|---:|---:|---:|
| Alpes, ancien défaut (50) | 420 ms | 0,158 dB | 99,71 % | 0,031 % |
| Alpes, nouveau défaut (20) | 300 ms | 0,114 dB | 99,96 % | 0,006 % |
| Beauce, ancien défaut (50) | 428 ms | 0,159 dB | 99,91 % | 0,009 % |
| Beauce, nouveau défaut (20) | 294 ms | 0,150 dB | 99,95 % | 0,005 % |

Restent quelques pixels isolés très faux (22 dB sur la carte des Alpes, jusqu'à 50 dB avec
sursol à 868 MHz), sans cause unique identifiée : voir [FAST_MODE.md](FAST_MODE.md).

## Moins de points calculés : coûteux en fidélité

Mesuré avant le partage des ancres, avec `fast 50`. Le terrain change tout : ces variantes,
acceptables dans les Alpes, ne le sont pas en plaine.

| Variante | Temps (Alpes) | ≤ 3 dB Alpes | ≤ 3 dB Beauce | ≤ 3 dB Toulouse | > 6 dB Beauce |
|---|---:|---:|---:|---:|---:|
| Telle quelle | 420 ms | 99,7 % | 99,9 % | 99,9 % | 0,01 % |
| 3600 radiales (`MAX_RADIALS=3600`) | 260 ms | 92,1 % | 83,7 % | 82,3 % | 8,2 % |
| `downsample: 2` | 122 ms | 76,8 % | 61,4 % | 55,0 % | 21,4 % |

- **3600 radiales** : déconseillé. Une version précédente de ce document le recommandait, sur la
  foi de la seule carte des Alpes.
- **`downsample: 2`** : à garder pour les aperçus.

## À faire (non testé)

- **Δh en `fast 1` et en mode exact** : environ 0,9 µs par appel, soit à peu près 60 % du temps
  de `fast 1`. Vectoriser le rééchantillonnage et la sélection des quantiles.
- **`fast 1` par défaut** : ×1,6 à ×1,7 par rapport au mode exact, pour 0,008 dB d'écart au plus
  sur les cartes testées. `fast: 0` resterait la référence.
- **Analyse du relief en `fast` ≥ 2** (`profile_at`) : vectoriser la fin de `QuickPfl`
  (hauteurs effectives, horizons terre lisse) dans `batch.rs`. Sur un cœur E, hors Δh, elle
  coûte environ 90 ns par point, autant que le calcul de perte.
- **Mesurer sur un vrai N100, dans l'image Docker** : mémoire, cache et bibliothèque C (musl)
  diffèrent.

## Écarté

| Piste | Raison |
|---|---|
| Compiler pour `x86-64-v3` | presque aucun gain en mode rapide, mode exact 12 à 19 % plus lent (cœurs P) |
| Instructions FMA dans `batch.rs` | 2 % au mieux |
| `fast: 200` | 5 % de gain sur `fast 50`, écart moyen doublé (0,32 dB) |
| Un pas sur 2 interpolé | −12 % de temps, 92,6 % des pixels à 3 dB près dans les Alpes, 87 % en Beauce (simulation) |
| N'interpoler que là où les pixels voisins sont d'accord (à 3 dB près) | simulation : il reste 61 à 86 % des pixels à calculer, avant le surcoût des passes |
| Tolérance de courbure de 10 % | 1 % de mieux que 2 % |
