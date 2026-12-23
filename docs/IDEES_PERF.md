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

Pour `fast 50`, l'ensemble des simplifications réservées à `fast` ≥ 2 passe l'écart moyen de
0,147 à 0,158 dB, et l'écart maximal (pixels isolés) de 13,0 à 22,6 dB.

## À faire : gagner en perdant de la fidélité

Mesuré avec un prototype, en plus des simplifications ci-dessus :

| Variante de `fast 50` | Temps | Écart moyen | ≤ 3 dB | > 6 dB |
|---|---:|---:|---:|---:|
| Telle quelle | 420 ms | 0,16 dB | 99,7 % | 0,03 % |
| Un pas calculé sur 2, l'autre interpolé | 369 ms | 0,83 dB | 92,6 % | 2,8 % |
| 3600 radiales au lieu de 7200 | 260 ms | 0,90 dB | 92,1 % | 2,8 % |
| Les deux | 210 ms | 1,35 dB | 87,1 % | 4,8 % |
| `downsample: 2` | 122 ms | 2,45 dB | 76,8 % | 9,8 % |

- **3600 radiales** : le meilleur compromis, disponible sans changer le code avec
  `MAX_RADIALS=3600`. Une option par requête serait plus souple.
- **Un pas sur 2** : à coder ; moins intéressant que de réduire les radiales.
- **`downsample: 2`** : existe déjà, à garder pour les aperçus.

## À faire : gagner sans perdre de fidélité (non testé)

- **Δh en `fast 1` et en mode exact** : environ 0,9 µs par appel, soit à peu près 60 % du temps
  de `fast 1`. Vectoriser le rééchantillonnage et la sélection des quantiles.
- **`fast 1` par défaut** : ×1,6 à ×1,7 par rapport au mode exact, pour 0,008 dB d'écart au plus
  sur les cartes testées. `fast: 0` resterait la référence.
- **Analyse du relief en `fast` ≥ 2** (`profile_at`) : elle pesait bien plus que le calcul de
  perte (environ 18 % du temps) avant les simplifications. Vectoriser la fin de `QuickPfl`
  (hauteurs effectives, horizons terre lisse) dans `batch.rs`.
- **Mesurer sur un vrai N100, dans l'image Docker** : mémoire, cache et bibliothèque C (musl)
  diffèrent.

## Écarté

| Piste | Raison |
|---|---|
| Compiler pour `x86-64-v3` | presque aucun gain en mode rapide, mode exact 12 à 19 % plus lent (cœurs P) |
| Instructions FMA dans `batch.rs` | 2 % au mieux |
| `fast: 200` | 5 % de gain sur `fast 50`, écart moyen doublé (0,32 dB) |
| Tolérance de courbure de 10 % | 1 % de mieux que 2 % |
