# Revue de code : bugs et améliorations

Revue du 12/12/2026, sur le commit `d937e5a`. État de départ : `cargo test --workspace` passe,
`cargo clippy --all-targets` ne signale qu'une dépendance inutilisée (`thiserror`).

Corrections appliquées le 12/12/2026 : tous les points ci-dessous ont été traités (voir le tableau
et les notes de mise en œuvre en fin de document).

Le portage ITM (`crates/itm`) a été relu contre la logique NTIA v1.3 : aucune divergence trouvée
(les 5 cas NTIA et les tests bit à bit des optimisations le confirment). Les problèmes ci-dessous
viennent tous du serveur (MNE, API, limites) et de l'interface web.

Légende : 🔴 bug confirmé · 🟠 bug probable ou risque réel · 🟡 amélioration.

---

## 1. 🔴 MNE : mauvaise tuile voisine au bord sud des tuiles

**Où** : `crates/server/src/dem.rs:451` (`nearest_global`) et `dem.rs:471-479` (`elevation`).

**Problème** : dans le format Copernicus, la tuile `N45` porte les centres de pixels de
latitude `]45, 46]` : sa première ligne est à 46,0 et sa dernière à 45 + 1/1200. La ligne de
centres à exactement 45,0 appartient donc à la tuile `N44` (sa première ligne).
Quand l'interpolation bilinéaire sort de la tuile par le bas, `nearest_global` cherche le
pixel voisin avec `TileKey::containing(la, lo)`, c'est-à-dire `floor(45,0) = 45` : elle
retombe dans la tuile `N45` et `nearest` bloque la ligne sur 1199. Le pixel de 45,0 n'est
jamais lu depuis le nord, et le point de latitude 45,0 lui-même est lu dans la mauvaise tuile.
En longitude, il n'y a pas de problème (colonnes `[5, 6[`).

**Reproduit** : test temporaire avec une tuile `N45` à 100 m partout et une tuile `N44` à 0 m :

| latitude | obtenu | attendu |
|---|---|---|
| 44,99999 | 0 | ≈ 0,1 |
| 45,00000 | **100** | 0 (centre de pixel de N44) |
| 45,00020 | **100** | ≈ 24 |
| 45,00040 | **100** | ≈ 48 |
| 45,00080 | 100 | ≈ 96 |

**Conséquence** : sur chaque parallèle entier, une bande d'un demi-pixel (≈ 46 m) prend la
valeur de la ligne du dessus au lieu d'être interpolée, avec une marche à 45,0. L'effet sur ITM
est faible sur du relief doux, mais il peut créer un faux obstacle ou en masquer un, en relief
escarpé (falaise, bâtiment dans un MNS).

**Correction proposée** : choisir la tuile selon l'appartenance des pixels, pas avec `floor`.
Pour ce format, `TileKey::containing(la - 0.5 * t.dlat, lo)` suffit. Plus robuste : résoudre
explicitement la tuile voisine (`lat - 1` si `r >= height`, `lat + 1` si `r < 0`, idem en
colonnes) puis convertir la position dans le repère de cette tuile. Ajouter le test ci-dessus
comme test de non-régression dans `crates/server/tests/dem.rs` (les points de test actuels,
comme `(45.0, 5.5)`, ne le voient pas parce que le relief analytique est continu et que la
tolérance est de 3 m).

---

## 2. 🔴 La limite de calculs de couverture saute quand le client se déconnecte

**Où** : `crates/server/src/api.rs:544-564`.

**Problème** : le jeton du sémaphore (`_permit`) appartient au futur async du handler. Si le
client ferme la connexion (bouton « Annuler » de l'UI, timeout d'un proxy, `curl` interrompu),
axum abandonne ce futur et le jeton est rendu. Mais la tâche `spawn_blocking` continue : un
`JoinHandle` abandonné n'annule pas la tâche. L'UI l'admet d'ailleurs : « le serveur termine
le calcul en cours » (`app.js:573`).

**Scénario** : lancer une couverture de 150 km et annuler, dix fois de suite. On a alors 10
calculs simultanés alors que `COVERAGE_CONCURRENCY=2`, et le CPU et la mémoire (≈ 8 octets par
pixel, plus les profils) sont saturés. C'est un déni de service accessible à n'importe quel
client.

**Correction proposée** :
- déplacer le jeton (`OwnedSemaphorePermit`, qui est `Send`) dans la fermeture bloquante, et
  le garder jusqu'à la fin de l'encodage PNG ou GeoTIFF ;
- en plus, annuler pour de bon : un `Arc<AtomicBool>` passé à `coverage::compute`, testé à
  chaque radiale, et levé par un « drop guard » dans le handler. Le bouton « Annuler »
  libérerait alors vraiment le serveur.

---

## 3. 🟠 Une erreur 403 marque la tuile comme « mer », pour toujours

**Où** : `dem.rs:344` (`StatusCode(404 | 403)`), `dem.rs:299` et `dem.rs:328` (création du
marqueur `.missing`).

**Problème** : le bucket S3 renvoie 403 pour une clé absente, mais un proxy d'entreprise, un
WAF, une limite de débit ou une politique d'accès changée renvoient aussi 403. La tuile est
alors marquée `.missing` sur disque : l'altitude est de 0 m pour toujours, sans erreur, et
seul un `info` apparaît dans les logs. Les résultats sont faux sans que personne ne le voie,
jusqu'à ce qu'on supprime le marqueur à la main.

**Correction proposée** : décider ce qui est « mer » avec la liste officielle des tuiles
(`tileList.txt` du bucket, téléchargée une fois et mise en cache), ou au minimum ne créer le
marqueur que sur 404, ou sur un 403 dont le corps XML contient `NoSuchKey`/`AccessDenied` du
bucket. Donner une durée de vie aux marqueurs, ou proposer une commande pour les purger.

---

## 4. 🟠 Une tuile téléchargée corrompue bloque la zone jusqu'à intervention manuelle

**Où** : `dem.rs:296-297` (`load`) et `dem.rs:354-367` (`download`).

**Problème** : `download` renomme le `.part` en `.tif` sans rien vérifier (ni
`Content-Length`, ni décodage). Seul `ensure_on_disk` (prefetch) vérifie l'en-tête TIFF. Une
page HTML renvoyée en 200 par un portail captif, ou un corps tronqué, finit dans le cache :
chaque requête suivante échoue en 502 (« accès MNE ») tant que le fichier n'est pas supprimé
à la main.

**Correction proposée** : décoder (`read_geotiff`) le `.part` avant le `rename`, et supprimer
le fichier en cas d'échec. Comparer la taille reçue au `Content-Length`. Si une tuile du
dossier de cache ne se décode pas, la supprimer et la retélécharger une fois (jamais dans
`local_dir`, qui est en lecture seule).

---

## 5. 🟠 `max_p2p_km` (1000 km) inaccessible à cause de `max_tiles` (64)

**Où** : `api.rs:371-372`, `geo.rs` (`path_bbox`), `api.rs:33-45` (limites par défaut).

**Problème** : le point à point charge toutes les tuiles du rectangle englobant du trajet, pas
seulement celles qu'il traverse. Pour 1000 km en diagonale, depuis (43° N, 2° E) :

| azimut | tuiles du rectangle | tuiles réellement traversées |
|---|---|---|
| 30° | 81 | ≈ 15 |
| 45° | 77 | ≈ 15 |
| 60° | 65 | ≈ 15 |

Les trois sont refusés (400 « zone trop grande »). La limite annoncée par `/v1/info` ne
correspond donc pas au comportement réel.

**Même cause, autre endroit** : `elevation_many` (`api.rs:264-268`). Deux points éloignés, ou
de part et d'autre de l'antiméridien (179,9° et −179,9°), donnent un rectangle de toute la
planète, refusé lui aussi.

**Correction proposée** : une méthode `Dem::tile_set_for_keys(keys)`, avec les clés calculées
en échantillonnant le trajet (pas ≤ 1 km, plus les voisines pour l'interpolation aux bords),
ou en prenant les tuiles des points (plus leurs voisines) pour `elevation_many`. La limite
`max_tiles` porterait alors sur le nombre réel de tuiles.

---

## 6. 🟠 Classement des erreurs par recherche de texte, et 502 trompeurs

**Où** : `crates/server/src/error.rs:47-59`, `Cargo.toml` du serveur (`thiserror` inutilisé).

**Problème** : `From<anyhow::Error>` renvoie 400 si le message contient « zone trop grande »,
et 502 « accès MNE : … » dans tous les autres cas. Une erreur d'encodage PNG ou GeoTIFF
(`api.rs:608`, `api.rs:614`) ou une tuile locale illisible devient donc un 502 « accès MNE »,
alors qu'il s'agit d'une erreur interne (500) ou d'une donnée locale invalide. Le classement
casse aussi en silence si quelqu'un reformule le message.

**Correction proposée** : une énumération `DemError { TooManyTiles, Download, Decode, Io }`
avec `thiserror`, ce qui utilise enfin la dépendance déclarée et supprime l'avertissement de
cargo. Chaque variante a son propre code HTTP. Les erreurs `raster_out` deviennent des 500.

---

## 7. 🟠 Les téléchargements occupent le pool rayon du calcul

**Où** : `dem.rs:389-393` (`tile_set`, `par_iter().with_max_len(1)`).

**Problème** : le chargement des tuiles, avec téléchargement HTTP possible (timeout de
120 s), tourne sur le pool rayon global, celui qu'utilisent aussi `coverage::compute`. Une
requête qui attend 4 à 6 téléchargements immobilise autant de threads de calcul, ce qui
ralentit les couvertures des autres clients. Les requêtes p2p et altitude ne sont pas
limitées non plus. Elles peuvent occuper jusqu'aux 512 threads `spawn_blocking` par défaut de
tokio.

**Correction proposée** : un pool dédié aux E/S (`rayon::ThreadPool` séparé ou
`std::thread::scope`), et un sémaphore (ou `tower::limit::ConcurrencyLimitLayer`) pour p2p et
altitude.

---

## 8. 🟠 Verrous empoisonnés après une panique

**Où** : `dem.rs:262-277` (`lock().unwrap()` partout).

**Problème** : `read_geotiff` s'exécute pendant qu'on tient le verrou de la tuile. Si le
décodeur `tiff` panique sur un fichier malformé, le verrou de cette tuile est empoisonné. Toutes les requêtes suivantes
qui la touchent paniquent alors à leur tour (500 « tâche interrompue »), jusqu'au redémarrage.

**Correction proposée** : `lock().unwrap_or_else(|e| e.into_inner())` (l'état protégé est
`()` ou un cache LRU, sans invariant à protéger), ou `parking_lot::Mutex`, qui n'a pas
d'empoisonnement.

---

## 9. 🟡 Export PNG de l'UI : image en Web Mercator, emprise en lat/lon

**Où** : `crates/server/web/app.js:636`, avec `renderLayer` (`app.js:510-540`).

**Problème** : le canevas est reprojeté ligne par ligne en Web Mercator pour Leaflet, ce qui
est correct à l'écran, et c'est ce canevas que le bouton « PNG » exporte. Un utilisateur qui
cale ce PNG dans un SIG avec l'emprise lat/lon le verra décalé : de l'ordre de 1,7 km au
centre d'une carte de 150 km à 45° N.

**Correction proposée** : exporter une version non reprojetée (lignes linéaires en latitude),
ou demander `format: "png"` au serveur. Dans les deux cas, ajouter un fichier `.pgw`/`.wld`,
ou indiquer clairement que l'export est « pour affichage seulement ».

---

## 10. 🟡 Limites de ressources

- **JSON géant** (`api.rs:639-657`) : `format: "json"` est permis jusqu'à 6001 × 6001 pixels,
  soit 36 M valeurs et plus de 300 Mo de JSON construits en mémoire (`serde_json::Value`).
  Limiter ce format à environ 1000 × 1000, ou le sérialiser en flux.
- **Radiales plafonnées** (`coverage.rs:138-139`) : à 150 km en grille native à 45° N, il
  faudrait environ 14 400 radiales, et le plafond `max_radials = 7200` les divise par deux. Au
  bord, l'écart entre radiales (≈ 130 m) dépasse alors la taille du pixel (≈ 65 m) : en mode
  `nearest`, des pixels voisins reprennent la même valeur. Ce n'est pas un bug, mais il faut
  le documenter ou le signaler dans `stats`.
  `max_radials` et `max_elevation_points` ne se règlent pas en ligne de commande, alors que
  les autres limites le peuvent (`main.rs:80-112`).
- **Pas de timeout de requête** : ajouter `tower_http::timeout::TimeoutLayer`, cohérent avec
  l'annulation du point 2.
- **`color_weak == color_strong`** (`raster_out.rs:118-120`) : `span == 0`, et tous les pixels
  deviennent transparents sans message. Renvoyer 400.

---

## 11. 🟡 Signaler à l'utilisateur les données manquantes

Avec `DEM_DOWNLOAD=false`, une tuile absente vaut 0 m et seul un `warn!` apparaît dans les
logs du serveur (`dem.rs:291-294`). Le client reçoit un résultat plausible mais faux. Proposer
un champ `missing_tiles` (ou un avertissement dans `warnings.messages`) dans la réponse p2p
et dans `x-coverage-stats`. `TileSet` sait déjà quelles clés valent `None`.

---

## 12. 🟡 Robustesse de la CLI `prefetch` et de `normalize_lon`

- `normalize_lon` (`dem.rs:491-500`) boucle à l'infini pour une valeur énorme (`1e300 - 360 ==
  1e300`). L'API n'y arrive pas, puisque les coordonnées sont validées, mais
  `rem_euclid(360.0)` est plus sûr et plus simple.
- `prefetch` (`main.rs:256`) vérifie seulement `ouest < est`. Avec `--bbox 0,-1e9,1,1e9`,
  `keys_for_bbox` construit des milliards de clés, avec un `Vec::contains` en O(n²), **avant**
  de tester `max_tiles` : le programme se bloque. Vérifier `est − ouest ≤ 360` et compter les
  tuiles avant de les construire. Un `HashSet` dans `keys_for_bbox` serait aussi utile.

---

## 13. 🟡 Petites choses

- `key_locks` (`dem.rs:208`) ne se vide jamais. La taille reste bornée (environ 26 000 tuiles
  au maximum), donc ce n'est pas grave, mais on peut retirer l'entrée après le chargement.
- `/v1/info` code en dur `"max_downsample": 8` (`api.rs:90`), et le handler répète `1..=8`
  (`api.rs:519`) : en faire une constante commune.
- Le cache LRU compte aussi les entrées `None` (mer), ce qui est sans gravité.
- Le `Dockerfile` fait `COPY . .` avant la compilation : toute modification du README relance
  la compilation des dépendances (le cache de `target` limite les dégâts). `cargo-chef`
  permettrait une vraie couche de dépendances.

---

## Ordre suggéré

1. Point 2 (déni de service, correction de quelques lignes) et point 1 (résultat faux,
   correction locale plus un test).
2. Points 3 et 4 (cache MNE faux en silence ou bloqué).
3. Point 5 (limites incohérentes), puis point 6 (erreurs typées, retrait de l'avertissement
   `thiserror`).
4. Le reste selon le besoin.

---

## Corrections appliquées (12/12/2026)

| # | État | Correction |
|---|---|---|
| 1 | ✅ | `TileSet::nearest_global` choisit la tuile avec `lat - 0.5 × dlat`, donc la ligne 45,0 est lue dans `N44`. Test de non-régression `south_edge_uses_neighbour_tile` (N45 = 100 m, N44 = 0 m). |
| 2 | ✅ | `OwnedSemaphorePermit` déplacé dans la tâche bloquante, qui couvre désormais calcul, conversion et encodage. Annulation réelle via `Arc<AtomicBool>` et `CancelOnDrop` ; `coverage::compute_cancellable` vérifie le drapeau à chaque radiale. Le message de l'UI ne prétend plus que le serveur termine le calcul. |
| 3 | ✅ | Seuls un 404 ou un 403 contenant `<Code>NoSuchKey</Code>` sont traités comme « mer ». Un 403 générique (proxy, WAF, droits) ne crée plus de `.missing`. Test `forbidden_is_not_memorised_as_sea`. |
| 4 | ✅ | `Content-Length` comparé à la taille reçue, `.part` décodé avant `rename`, `.part` supprimé en cas d'échec. Une tuile de cache illisible est supprimée et retéléchargée. Tests `invalid_download_is_not_kept` et couverture du cache corrompu. |
| 5 | ✅ | Nouvelle méthode `Dem::tile_set_for_keys`. `geo::path_tile_keys` échantillonne le trajet tous les 500 m et ne garde que les tuiles à moins d'environ 1 km de chaque échantillon (`dem::keys_near`) ; `GET`/`POST /v1/elevation` utilisent aussi `keys_near` pour chaque point. Tests `long_path_uses_few_tiles` (1000 km à 30/45/60°, ≤ 64 tuiles), `short_path_inside_one_tile_loads_one_tile` et `path_tiles_cover_every_profile_pixel`. Un p2p de 878 km passe sans « zone trop grande ». |
| 6 | ✅ | `DemError { TooManyTiles, Download, Decode, Io }` avec `thiserror` : 400, 502, 500 et 500. `From<anyhow::Error>` ne fait plus de recherche de texte et renvoie 500 ; les erreurs `raster_out` sont donc des 500. |
| 7 | ✅ | Pool `rayon::ThreadPool` dédié aux E/S MNE (`DEM_IO_THREADS`, défaut 4). Sémaphore `AppState::work_slots` pour les p2p et altitudes bloquants (`BLOCKING_CONCURRENCY`, défaut 32), jeton détenu par la tâche. |
| 8 | ✅ | Accès aux verrous via `lock().unwrap_or_else(|e| e.into_inner())` pour le cache LRU, `key_locks` et le verrou par tuile. |
| 9 | ✅ | L'export PNG de l'UI utilise une image non reprojetée (EPSG:4326, lignes linéaires en latitude) et télécharge un fichier `.pgw`. L'affichage Leaflet reste en Web Mercator. |
| 10 | ✅ | `format: "json"` limité à 1 000 000 pixels (`MAX_JSON_PIXELS`). `TimeoutLayer` avec `REQUEST_TIMEOUT_S` (défaut 600 s, réponse 503). `MAX_RADIALS` et `MAX_ELEVATION_POINTS` réglables en CLI/env. `color_weak == color_strong` renvoie 400 pour un PNG. Le plafond de radiales est documenté dans le README. |
| 11 | ✅ | `missing_tiles` dans les réponses p2p, dans `GET`/`POST /v1/elevation` et dans `x-coverage-stats` (`CoverageStats::missing_tiles`). `TileSet::missing_keys` fournit la liste triée. |
| 12 | ✅ | `normalize_lon` utilise `rem_euclid(360.0)` et reste fini pour `1e300`. `prefetch` vérifie `est − ouest ≤ 360°`, compte les tuiles avec `bbox_key_count` avant de les construire, et `keys_for_bbox` déduplique avec un `HashSet`. |
| 13 | ✅ | `key_locks` est nettoyé après chargement, `MAX_DOWNSAMPLE` est une constante partagée, et le Dockerfile utilise `cargo-chef` (couche de dépendances). Le cache LRU continue de compter les entrées `None` (mer), ce qui reste sans gravité. |

### Vérification des corrections (12/12/2026)

Les corrections ci-dessus ont été relues (commit `3e688fe`). `cargo test` et `clippy` passaient,
mais la relecture a trouvé des régressions et des points à reprendre, corrigés dans le commit
suivant :

| Gravité | Problème introduit | Correction |
|---|---|---|
| 🟠 | **Tuiles chargées en trop (point 5).** `path_tile_keys` et `elevation_many` ajoutaient les 8 tuiles voisines de chaque échantillon. Un trajet de 3 km au milieu d'une tuile en chargeait 9 au lieu d'une, donc 8 téléchargements inutiles (5 à 30 Mo chacun), un cache LRU vidé 9 fois plus vite, et des tuiles de mer voisines signalées à tort dans `missing_tiles`. | Nouvelle fonction `dem::keys_near` : tuiles à moins de 0,01° en latitude (0,01°/cos φ en longitude, au plus 1°) d'un point. Le trajet est échantillonné tous les 500 m, ce qui couvre chaque point du profil et ses pixels voisins. `TileKey::with_neighbors` est supprimée. Le trajet de 3 km ne charge plus qu'une tuile. |
| 🟠 | **Timeout en 408, hors CORS.** Un navigateur peut rejouer seul une requête qui reçoit un 408 sur une connexion réutilisée, ce qui relancerait une couverture de plusieurs minutes. Le `TimeoutLayer` était aussi placé à l'extérieur de `CorsLayer` : sa réponse n'avait pas d'en-têtes CORS. | Réponse 503, et `TimeoutLayer` placé sous la compression et CORS. |
| 🟠 | **Suppression d'une tuile de cache sans téléchargement.** Avec `DEM_DOWNLOAD=false`, une tuile de cache illisible était supprimée alors qu'elle ne pouvait pas être retéléchargée : la zone passait à 0 m sans erreur. | La tuile n'est supprimée que si le téléchargement est activé. Sinon, erreur `Decode` (500). |
| 🟡 | **Fuite de `key_locks`.** Le verrou par tuile n'était retiré que si le chargement réussissait sans que la tuile soit arrivée en cache entre-temps. Les erreurs et les attentes concurrentes laissaient l'entrée en place. | Nettoyage sur tous les chemins, avec une vérification `Arc::ptr_eq`. |
| 🟡 | **Double décodage.** `download` décodait la tuile pour la valider, puis `load` la relisait et la décodait une seconde fois. | `download` renvoie la tuile décodée. |
| 🟡 | **`TileKey::containing` pour un petit négatif.** `(-1e-20).rem_euclid(360.0)` vaut 360,0 en flottant : la tuile `E000` était choisie au lieu de `W001`. | `floor` puis `rem_euclid` en entiers (`i64`). Test ajouté. |

Le reste a été vérifié sans problème : bord sud des tuiles, annulation des couvertures (le
jeton reste dans la tâche bloquante, `CancelOnDrop`), 403/404, validation des téléchargements,
pool d'E/S (aucun appel rayon pendant qu'un verrou de tuile est tenu, donc pas d'interblocage),
erreurs typées, export PNG + `.pgw` (bords de pixels de `x-bounds`, centre du pixel 0 dans le
`.pgw`) et Dockerfile `cargo-chef`.

### Notes de mise en œuvre

- Nouvelles variables : `DEM_IO_THREADS`, `MAX_RADIALS`, `MAX_ELEVATION_POINTS`,
  `BLOCKING_CONCURRENCY`, `REQUEST_TIMEOUT_S`. Elles sont documentées dans le README.
- Tests ajoutés : bord de tuile N44/N45, 403 non mémorisé, téléchargement invalide, annulation
  d'une couverture, trajet long, trajet court limité à une tuile, couverture de chaque pixel du
  profil (bords de tuile, antiméridien, 70° N), longitudes extrêmes.
- Le README documente aussi `missing_tiles`, la limite JSON et l'export PNG + `.pgw`.

### Limites restantes

- Les marqueurs `.missing` créés à tort **avant** ce correctif ne sont pas purgés
  automatiquement : supprimer les fichiers concernés dans `dem-cache/` après mise à jour.
- `prefetch` ne décode pas les tuiles déjà présentes : seule la lecture côté serveur détecte et
  répare une tuile de cache corrompue.
- Près des pôles (au-delà de 89,4° environ), la marge en longitude de `keys_near` est plafonnée
  à 1° : un profil qui passe à moins de 1 km du pôle peut lire 0 m sur quelques points.

### Validation

- `cargo test --workspace` : OK.
- `cargo clippy --workspace --all-targets -- -D warnings` : OK.
- `node --check crates/server/web/app.js` : OK.
- `docker build --target build` avec `cargo-chef` : OK (amd64).
