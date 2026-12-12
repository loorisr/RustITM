# Comparaison avec Signal-Server : TX à Chambéry

Comparaison du 12/12/2026 entre itm-api (commit `fabbad1`) et
[Signal-Server](https://github.com/loorisr/Signal-Server) (commit `64a1bb6`), compilé avec ses
options par défaut (`-O3 -march=native -ffast-math`), sur les mêmes tuiles Copernicus GLO-90.

Paramètres communs : NTIA ITM v1.3 (`-pm 13` dans Signal-Server), 145 MHz, émetteur à 30 m,
récepteur à 2 m, climat continental tempéré, N0 = 301, ε = 15, σ = 0,005 S/m, polarisation
verticale, 50 % de temps, de lieux et de situations, `mdvar 0` des deux côtés (Signal-Server
appelle `ITM_P2P_CR` en mode « message unique »).

En résumé : le cœur ITM des deux outils est le même. Les écarts viennent surtout de la façon dont
chacun lit le MNE, et un peu de la conversion en `float` faite dans Signal-Server. À modèle égal
(NTIA v1.3), itm-api calcule la carte 1,7 à 1,8× plus vite que Signal-Server.

## 1. Le code ITM seul (mêmes profils de terrain)

Les mêmes profils ont été donnés à trois versions du modèle : 7 056 profils sur 72 radiales
(tous les 5°) autour de Chambéry (45,5646° N, 5,9178° E), de 1 à 100 km par pas d'environ 1 km.

- le crate `itm` (Rust, `f64`) ;
- le code NTIA d'origine, tel qu'importé dans Signal-Server au commit `2597f81` (C++, `double`) ;
- le code NTIA actuel de Signal-Server (C++, `float`), avec ses options de compilation.

| Comparaison | Écart moyen | > 0,1 dB | > 1 dB | Max |
|---|---:|---:|---:|---:|
| itm-api vs code NTIA d'origine (`double`) | 0,000 dB | 0 % | 0 % | 0,000 dB |
| Code NTIA d'origine vs Signal-Server `-pm 13` (`float`) | 0,03 dB | 6,4 % | 0,37 % | 5,6 dB |

- **itm-api donne exactement les mêmes valeurs que le code NTIA v1.3 d'origine** sur tous les
  profils.
- **Le `-pm 13` de Signal-Server n'est plus le code NTIA d'origine.** Le commit `0b506dc`
  (« use float instead of double ») l'a passé entièrement en `float`. Le commit `00cb704` a aussi
  remplacé `pow(x, 1/3)` par `cbrt`, sans effet mesurable. Aucune autre modification de la
  logique n'a été trouvée (diff du code actuel contre `2597f81`, `double` remplacé par `float`).
  `-ffast-math` ne change aucun résultat.
- **Le pire cas (5,6 dB, radiale 225°, 96,8 km)** se produit quand deux crêtes ont presque le
  même angle vu du récepteur (0,009905 contre 0,009923 rad). En `float`, ITM choisit l'horizon à
  0,46 km au lieu de celui à 12,1 km, et le mode passe de troposcatter à diffraction. D'autres
  écarts viennent des ajustements linéaires (hauteurs effectives) : sur le lien Mont du Chat →
  Chambéry, h_e côté RX vaut 166,2 m en `double` et 157,0 m en `float` (0,19 dB d'écart).

## 2. Liens point à point vers Chambéry

60 émetteurs : 10 sites nommés et 50 points tirés au hasard entre 5 et 95 km de Chambéry (graine
fixe). Récepteur à Chambéry.

Le profil de Signal-Server a été reconstruit en Rust : `n = ceil(√(dx² + dy²))` échantillons,
où `dx` et `dy` sont les écarts en pixels (1200 par degré, sans facteur cos(lat), donc un pas
d'environ 93 m nord–sud et 65 m est–ouest), points sur le grand cercle, dernier échantillon sur
le récepteur, altitude du pixel le plus proche. Avec ce profil, itm-api retrouve le résultat PPA
de Signal-Server (183,63 dB pour Grenoble des deux côtés), ce qui permet de séparer les causes
d'écart :

| Cause | Biais | Écart moyen | Médiane | ≤ 1 dB | ≤ 3 dB | Max |
|---|---:|---:|---:|---:|---:|---:|
| 1. `float` → `double` (même profil) | −0,09 | 0,10 | 0,00 | 98 % | 98 % | 5,2 |
| 2. Pixel le plus proche → bilinéaire (même pas) | +0,08 | **1,41** | 0,70 | 65 % | 90 % | 11,7 |
| 3. Pas propre à l'azimut → pas fixe de 92,66 m | +0,11 | 0,36 | 0,16 | 97 % | 98 % | 9,8 |
| **Total : itm-api vs Signal-Server** | +0,09 | **1,29** | 0,64 | 62 % | **93 %** | 11,4 |

Écarts en dB ; biais = itm-api − Signal-Server.

| Lien → Chambéry | km | Signal-Server | itm-api (profil Signal-Server) | itm-api (bilinéaire, pas Signal-Server) | itm-api (défaut) |
|---|---:|---:|---:|---:|---:|
| Grenoble | 44,5 | 183,63 | 183,63 | 189,08 | 188,86 |
| Lyon | 87,9 | 184,63 | 184,63 | 184,71 | 184,75 |
| Annecy | 40,7 | 173,53 | 173,53 | 175,12 | 175,01 |
| Albertville | 38,9 | 171,37 | 171,38 | 171,34 | 171,71 |
| Aix-les-Bains | 13,8 | 127,14 | 127,14 | 126,09 | 126,09 |
| Mont du Chat | 12,3 | 150,24 | 150,24 | 151,08 | 150,04 |
| Bourg-en-Bresse | 89,1 | 183,46 | 183,47 | 183,60 | 183,30 |
| Valence | 106,6 | 186,42 | 186,43 | 186,47 | 186,46 |
| Mont Granier | 11,4 | 148,72 | 148,71 | 148,80 | 148,80 |
| Nivolet | 5,8 | 90,97 | 90,97 | 90,97 | 90,97 |

L'interpolation du MNE est la principale cause d'écart : sur le lien Grenoble, la seule lecture
bilinéaire au lieu du pixel le plus proche ajoute 5,5 dB. Aucun des deux choix n'est plus juste :
ce sont deux lectures d'un MNE à 90 m, et ITM est très sensible à quelques mètres au sommet d'un
obstacle.

## 3. Carte de couverture, TX à Chambéry, rayon 100 km

itm-api : mode exact (`fast: 0`), `interp: nearest`, 3085 × 2161 px, 4,47 M appels ITM.
Signal-Server : `-pm 13 -R 100`, sans `-erp`, grille brute lue avec `SS_RAW_DUMP` (affaiblissement
en dB entiers, tronqués). Les deux grilles tombent exactement sur les mêmes pixels du MNE
(décalage max 0,0000 pixel). Comme Signal-Server tronque l'affaiblissement au dB entier, 0,5 dB a
été ajouté à ses valeurs avant la comparaison. 4,12 M pixels sont comparés.

| Zone | Pixels | Biais SS − itm-api | Médiane | Écart absolu médian | ≤ 1 dB | ≤ 3 dB | ≤ 6 dB | Max |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| **0–100 km** | 4 122 231 | +0,68 | +0,17 | 0,71 | 59,3 % | **81,3 %** | 91,1 % | 82,3 |
| 0–10 km | 52 255 | +1,62 | +0,12 | 0,98 | 50,6 % | 75,3 % | 86,6 % | 68,5 |
| 10–20 km | 156 782 | +0,60 | +0,11 | 0,74 | 58,4 % | 82,0 % | 92,4 % | 82,3 |
| 20–30 km | 261 298 | +0,97 | +0,19 | 0,68 | 60,1 % | 80,9 % | 90,6 % | 75,0 |
| 30–40 km | 365 255 | +0,96 | +0,19 | 0,71 | 58,7 % | 80,6 % | 90,9 % | 67,8 |
| 40–50 km | 460 955 | +1,01 | +0,20 | 0,76 | 57,3 % | 79,7 % | 90,3 % | 67,8 |
| 50–60 km | 544 764 | +0,89 | +0,23 | 0,83 | 55,0 % | 79,3 % | 90,5 % | 56,3 |
| 60–70 km | 583 091 | +0,64 | +0,20 | 0,78 | 56,8 % | 80,2 % | 90,9 % | 57,9 |
| 70–80 km | 602 786 | +0,55 | +0,16 | 0,69 | 60,7 % | 82,6 % | 91,9 % | 69,6 |
| 80–90 km | 578 003 | +0,36 | +0,13 | 0,66 | 62,3 % | 83,3 % | 91,8 % | 67,2 |
| 90–100 km | 517 042 | +0,25 | +0,12 | 0,59 | 64,5 % | 83,6 % | 91,8 % | 60,2 |

Le README indique qu'« environ 65 % » des pixels sont à ±3 dB. Ce chiffre a été mesuré sur un
autre site (45,5° N, 6° E) et avant le commit `ef3782b` de Signal-Server, qui corrige des tuiles
lues un pixel trop au sud et des profils de couverture qui s'arrêtaient un échantillon avant le
pixel. Sur ce site, avec ces corrections, on obtient 81 %.

En plus des causes vues sur les liens (interpolation, pas, `float`), la carte dépend de
l'attribution des pixels aux radiales : chez Signal-Server, chaque pixel prend la valeur du
premier rayon qui le traverse ; chez itm-api, le point (radiale, pas) le plus proche du centre
du pixel.

## 4. Temps de calcul

Même carte (TX à Chambéry, rayon 100 km, 145 MHz), sur un Intel Core Ultra 7 265K (8 P + 12 E
cœurs, 20 threads). Meilleur de 3 exécutions.

| Outil, mode | ITM | 20 threads | 1 thread |
|---|---|---:|---:|
| Signal-Server `-pm 13` | NTIA v1.3 (`float`) | 1,38 s | 21,18 s |
| Signal-Server `-pm 1` | ITM de Signal-Server | 0,72 s | 9,70 s |
| Signal-Server `-pm 1 -fast 50` | ITM de Signal-Server | **0,29 s** | **2,38 s** |
| itm-api, exact | NTIA v1.3 (`double`) | 0,77 s | 12,17 s |
| itm-api, `fast: 1` | NTIA v1.3 (`double`) | 0,57 s | 9,00 s |
| itm-api, `fast: 50` | NTIA v1.3 (`double`) | 0,30 s | 4,42 s |

- Signal-Server : temps total du processus (`date` avant et après), `-number_threads 20` ou `1`,
  tuiles lues depuis `-demcache` (déjà rempli), sans `-geotiff` (aucune image écrite).
- itm-api : calcul seul (`examples/fast_compare.rs`, `RAYON_NUM_THREADS=20` ou `1`), tuiles
  déjà en mémoire, `interp: nearest`, 4,47 M appels ITM sur une grille de 3085 × 2161 px.
  Une requête HTTP ajoute la lecture des tuiles et l'encodage de la sortie.
- `fast: 50` contre le mode exact d'itm-api sur cette carte : écart moyen 0,14 dB, 99,74 % des
  pixels à ±3 dB, 0,13 % des pixels changent de côté du seuil −120 dBm (52 dBm PIRE).

Lecture :

- À modèle égal (NTIA v1.3), itm-api en mode exact est **1,8× plus rapide** que Signal-Server
  `-pm 13` sur 20 threads (0,77 s contre 1,38 s) et **1,7×** sur un thread (12,2 s contre
  21,2 s), tout en calculant en `double`.
- Le `-pm 13` de Signal-Server n'a pas de mode rapide. Son `-fast 50` ne fonctionne qu'avec son
  propre ITM (`-pm 1`). Il est alors au niveau d'itm-api `fast: 50` sur 20 threads (0,29 s
  contre 0,30 s) et 1,9× plus rapide sur un thread (2,4 s contre 4,4 s), grâce au calcul
  vectorisé de `lrprop` par paquets de 8 pixels (AVX2), qu'itm-api n'a pas.
- Gain de 1 à 20 threads : environ 15–16× pour les modes exacts des deux outils, 14,7× pour
  itm-api `fast: 50`, mais seulement 8,3× pour Signal-Server `-fast 50`, dont une part fixe
  (lancement du processus, lecture des tuiles) pèse davantage sur un temps aussi court.

## Autres différences

- **`mdvar`** : itm-api utilise 12 par défaut, Signal-Server 0. À 50 % de temps et de situations,
  le résultat est identique (0,000 dB sur 1 010 profils). À 90 %/90 %, l'écart atteint 6,5 dB.
  Signal-Server utilise `-rel` comme pourcentage de temps et `-conf` comme pourcentage de
  situations, avec les lieux fixés à 50 %.
- **Rayon terrestre** des calculs géométriques : 6 371 000 m dans Signal-Server, 6 371 008,8 m
  dans itm-api. L'effet est négligeable (environ 14 cm sur 100 km).
- **Rapport PPA de Signal-Server** : en `-pm 13`, il affiche « Model sub-type: City /
  Conservative » alors que le modèle est appelé en mode « message unique » (`mdvar 0`). Seule
  l'étiquette est fausse.

## Méthode

- Profils et pertes itm-api : petit programme Rust qui dépend des crates `itm` et `itm-server`
  (`geo::radial_profile`, `geo::path_profile`, `coverage::compute`, `itm::p2p`).
- Code NTIA `double` et `float` : un même programme C++ appelle `ITM_P2P_CR`, compilé une fois
  avec les sources de Signal-Server `2597f81` et une fois avec les sources actuelles.
- Liens Signal-Server : `signalserver -dem <tuiles> -lat <tx> -lon <tx> -rla 45.5646
  -rlo 5.9178 -txh 30 -rxh 2 -f 145 -pm 13 -o <nom>`, valeur « Computed path loss » du rapport.
- Carte Signal-Server : `SS_RAW_DUMP=<fichier> signalserver -dem <tuiles> -lat 45.5646
  -lon 5.9178 -txh 30 -rxh 2 -f 145 -R 100 -pm 13 -o <nom>` ; ligne `x` = 1200 × (lat − 44),
  colonne `y` = 1200 × (lon − 4).
