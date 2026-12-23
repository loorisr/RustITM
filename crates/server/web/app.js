/* Interface web ITM — JavaScript sans dépendance (hors Leaflet), sans étape de build. */
'use strict';
(() => {
  // ---------------------------------------------------------------- utilitaires
  const $ = (s, r = document) => r.querySelector(s);
  const $$ = (s, r = document) => [...r.querySelectorAll(s)];
  const STORE = 'itm-ui-v1';
  const fmt = (v, d = 1) => (v == null || !isFinite(v)) ? '—' : v.toLocaleString('fr-FR', { minimumFractionDigits: d, maximumFractionDigits: d });
  const esc = s => String(s).replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
  const uid = () => Date.now().toString(36) + Math.random().toString(36).slice(2, 8);
  const num = (el) => parseFloat(el.value);

  // Palette identique à celle du serveur (faible → fort)
  const RAMP = [[0, [48, 18, 59]], [0.2, [70, 107, 227]], [0.4, [40, 187, 236]], [0.6, [100, 253, 106]], [0.8, [249, 189, 37]], [1, [205, 32, 8]]];
  const LUT = new Uint8ClampedArray(256 * 3);
  for (let k = 0; k < 256; k++) {
    const t = k / 255;
    let i = 0;
    while (i < RAMP.length - 2 && t > RAMP[i + 1][0]) i++;
    const [t0, c0] = RAMP[i], [t1, c1] = RAMP[i + 1];
    const f = (t - t0) / (t1 - t0);
    for (let c = 0; c < 3; c++) LUT[k * 3 + c] = c0[c] + (c1[c] - c0[c]) * f;
  }
  const GRADIENT = 'linear-gradient(to right,' + RAMP.map(([t, c]) => `rgb(${c}) ${t * 100}%`).join(',') + ')';

  const SITE_COLORS = ['#2563eb', '#dc2626', '#16a34a', '#9333ea', '#ea580c', '#0891b2', '#be185d', '#4d7c0f'];
  const BANDS = [
    ['FM broadcast (98 MHz)', 98, 'horizontal'], ['Aviation VHF (125 MHz)', 125], ['Radioamateur 2 m (145 MHz)', 145],
    ['VHF marine (156,8 MHz)', 156.8], ['VHF professionnelle (160 MHz)', 160], ['TETRA (390 MHz)', 390],
    ['Radioamateur 70 cm (433 MHz)', 433], ['PMR446 (446,1 MHz)', 446.1], ['TNT / DVB-T (600 MHz)', 600, 'horizontal'],
    ['LTE 800 (806 MHz)', 806], ['LoRa EU868 (868 MHz)', 868], ['LoRa US915 (915 MHz)', 915], ['GSM 900 (942 MHz)', 942],
    ['GSM / LTE 1800 (1842 MHz)', 1842], ['UMTS / LTE 2100 (2140 MHz)', 2140], ['Wi-Fi 2,4 GHz (2437 MHz)', 2437],
    ['LTE 2600 (2655 MHz)', 2655], ['Wi-Fi 5 GHz (5500 MHz)', 5500],
  ];
  const DEFAULT_RADIO = {
    frequency_mhz: 446.1, polarization: 'vertical', climate: 'continental_temperate', epsilon: 15, sigma: 0.005,
    n0: 301, mdvar: 12, time: 50, location: 50, situation: 50, rx_gain_dbi: 0, default_eirp_dbm: 30, clutter_height_m: 0,
  };
  // Antenne directive : [champ, libellé, défaut, min, max] ; mêmes bornes que le serveur,
  // sauf le gain, qui ne sert qu'ici à calculer la PIRE.
  const ANTENNA = [
    ['gain_dbi', 'Gain (dBi)', 0, -20, 60],
    ['azimuth_deg', 'Azimut (°)', 0, 0, 360], ['h_beamwidth_deg', 'Ouv. horiz. (°)', 65, 1, 180], ['v_beamwidth_deg', 'Ouv. vert. (°)', 65, 1, 180],
    ['front_back_db', 'Av./arrière (dB)', 30, 0, 60], ['downtilt_deg', 'Tilt bas (°)', 0, -90, 90],
  ];
  const PATTERNS = { directional: 'Un lobe', bidirectional: 'Deux lobes opposés', omni: 'Tous azimuts' };
  const makeAntenna = (src = {}, model = null) => ({
    ...Object.fromEntries(ANTENNA.map(([k, , def, lo, hi]) => [k, typeof src[k] === 'number' && src[k] >= lo && src[k] <= hi ? src[k] : def])),
    pattern: Object.hasOwn(PATTERNS, src.pattern) ? src.pattern : 'directional',
    // Site enregistré avant l'ajout du gain : celui du modèle.
    ...(src.gain_dbi === undefined && Object.hasOwn(ANTENNA_MODELS, model) ? { gain_dbi: ANTENNA_MODELS[model][0] } : {}),
  });
  // Modèles : [gain typique (dBi), polarisation horizontale ? => [forme, ouv. horiz., ouv. vert., atténuation max]].
  // Valeurs indicatives en espace libre. Une Yagi est plus étroite dans le plan de ses éléments :
  // ses ouvertures s'échangent avec la polarisation.
  const beam = (e, h, fb) => horiz => horiz ? ['directional', e, h, fb] : ['directional', h, e, fb];
  const fixed = (...shape) => () => shape;
  const ANTENNA_MODELS = {
    'Dipôle λ/2': [2, horiz => horiz ? ['bidirectional', 78, 180, 20] : ['omni', 180, 78, 20]],
    'Verticale λ/4 (ground plane)': [2, fixed('omni', 180, 78, 20)],
    'Verticale colinéaire courte': [6, fixed('omni', 180, 30, 20)],
    'Verticale colinéaire longue': [9, fixed('omni', 180, 14, 20)],
    'HB9CV (2 éléments)': [6, beam(68, 120, 15)],
    'Yagi 3 éléments': [7.5, beam(62, 90, 18)],
    'Yagi 5 éléments': [9.5, beam(52, 68, 18)],
    'Yagi 7 éléments': [11.5, beam(45, 52, 20)],
    'Yagi 10 éléments': [13, beam(37, 41, 20)],
    'Yagi 15 éléments': [15, beam(30, 32, 22)],
    'Log-périodique': [7, beam(65, 100, 20)],
    'Patch': [8, fixed('directional', 70, 70, 20)],
    'Panneau sectoriel 65°': [17, fixed('directional', 65, 8, 28)],
    'Panneau sectoriel 120°': [15, fixed('directional', 120, 7, 25)],
    'Parabole 10°': [25, fixed('directional', 10, 10, 30)],
  };
  const QUANTITIES = {
    rx_power: { label: 'Puissance reçue', unit: 'dBm', weak: -120, strong: -40 },
    field_strength: { label: 'Champ', unit: 'dBµV/m', weak: 20, strong: 100 },
    path_loss: { label: 'Affaiblissement', unit: 'dB', weak: 180, strong: 80 },
  };
  const MODE_FR = { line_of_sight: 'Visibilité directe (courbe ITM)', diffraction: 'Diffraction', troposcatter: 'Troposcatter', not_set: '—' };
  const GEOM = { line_of_sight: ['Vue directe', 'ok'], single_horizon: ['Un obstacle', 'warn'], double_horizon: ['Deux horizons', 'bad'] };

  // ---------------------------------------------------------------- état persistant
  let state;
  try { state = JSON.parse(localStorage.getItem(STORE)) || {}; } catch { state = {}; }
  state.sites ??= [];
  state.radio = { ...DEFAULT_RADIO, ...(state.radio || {}) };
  state.view ??= { center: [46.6, 2.4], zoom: 6 };
  state.sites.forEach(s => {
    if (s.eirp_dbm !== undefined) { s.power_dbm ??= s.eirp_dbm; delete s.eirp_dbm; } // ancien nom
    if (s.antenna) s.antenna = makeAntenna(s.antenna, s.antenna_model);
  });
  const save = () => { try { localStorage.setItem(STORE, JSON.stringify(state)); } catch { /* stockage indisponible */ } };

  let info = { limits: { max_radius_km: 150, max_grid_side: 6001, max_radials: 7200 } };
  let mode = null;            // null | 'add-site' | 'pick-rx'
  let selectedSite = null;
  let rxPoint = null;         // {lat, lon}
  const layers = [];          // couvertures calculées
  const markers = new Map();  // id de site -> marqueur Leaflet

  // ---------------------------------------------------------------- API
  async function api(path, opts = {}) {
    const r = await fetch(path, { headers: { 'content-type': 'application/json' }, ...opts });
    if (!r.ok) {
      let msg = `${r.status} ${r.statusText}`;
      try { const t = await r.text(); try { msg = JSON.parse(t).error || t; } catch { msg = t || msg; } } catch { }
      throw new Error(msg);
    }
    return r;
  }
  function radioParams() {
    const p = state.radio;
    return {
      frequency_mhz: p.frequency_mhz, polarization: p.polarization, climate: p.climate, n0: p.n0,
      epsilon: p.epsilon, sigma: p.sigma, mdvar: +p.mdvar, time: p.time, location: p.location, situation: p.situation,
      rx_gain_dbi: p.rx_gain_dbi, clutter_height_m: p.clutter_height_m,
    };
  }

  function toast(msg, kind = '') {
    const el = document.createElement('div');
    el.className = 'toast ' + kind;
    el.textContent = msg;
    $('#toasts').append(el);
    setTimeout(() => el.remove(), kind === 'error' ? 9000 : 5000);
  }
  // Tuiles MNE absentes : le serveur les lit à 0 m. En mer c'est normal, ailleurs le résultat est faux.
  function missingNote(tiles) {
    if (!tiles?.length) return '';
    const names = tiles.map(t => t.replace(/^.*?_([NS]\d+)_00_([EW]\d+)_00_DEM$/, '$1 $2'));
    return `Relief absent, compté à 0 m : ${names.slice(0, 6).join(', ')}${names.length > 6 ? `… (${names.length} tuiles)` : ''}. Normal en mer ; sur terre, le résultat est faux.`;
  }
  function download(blob, name) {
    const a = document.createElement('a');
    a.href = URL.createObjectURL(blob);
    a.download = name;
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 5000);
  }

  // ---------------------------------------------------------------- carte
  const map = L.map('map', { zoomControl: true }).setView(state.view.center, state.view.zoom);
  const bases = {
    'OpenStreetMap': L.tileLayer('https://tile.openstreetmap.org/{z}/{x}/{y}.png', { maxZoom: 19, attribution: '© contributeurs OpenStreetMap' }),
    'Relief (OpenTopoMap)': L.tileLayer('https://{s}.tile.opentopomap.org/{z}/{x}/{y}.png', { maxZoom: 17, attribution: '© OpenStreetMap, SRTM · style © OpenTopoMap (CC-BY-SA)' }),
  };
  bases['OpenStreetMap'].addTo(map);
  L.control.layers(bases, null, { position: 'topright' }).addTo(map);
  L.control.scale({ imperial: false }).addTo(map);
  map.attributionControl.addAttribution('MNE Copernicus GLO-90 © DLR/Airbus, ESA/UE');
  map.on('moveend', () => { const c = map.getCenter(); state.view = { center: [c.lat, c.lng], zoom: map.getZoom() }; save(); });

  function setMode(m) {
    mode = m;
    const b = $('#mode-banner');
    b.hidden = !m;
    b.textContent = m === 'add-site' ? 'Cliquez sur la carte pour placer le site — Échap pour annuler'
      : m === 'pick-rx' ? 'Cliquez sur la carte pour placer le récepteur — Échap pour annuler' : '';
    map.getContainer().classList.toggle('picking', !!m);
  }
  document.addEventListener('keydown', e => { if (e.key === 'Escape') setMode(null); });

  map.on('click', e => {
    const p = { lat: e.latlng.lat, lon: e.latlng.lng };
    if (mode === 'add-site') { setMode(null); addSite(p); return; }
    if (mode === 'pick-rx') { setMode(null); setRxPoint(p); computeLink(); return; }
    if (e.originalEvent.shiftKey) {
      if (!state.sites.length) { toast('Ajoutez d\'abord un site émetteur.'); return; }
      showTab('link'); setRxMode('point'); setRxPoint(p); computeLink();
    }
  });

  // ---------------------------------------------------------------- onglets
  function showTab(name) {
    $$('#tabs button').forEach(b => b.classList.toggle('active', b.dataset.tab === name));
    $$('.tab').forEach(s => { s.hidden = s.id !== 'tab-' + name; });
  }
  $$('#tabs button').forEach(b => b.addEventListener('click', () => showTab(b.dataset.tab)));

  // ---------------------------------------------------------------- sites
  function siteIcon(s) {
    const a = s.antenna;
    const w = a && (a.pattern === 'omni' ? 360 : a.h_beamwidth_deg);
    const back = a?.pattern === 'bidirectional' ? ` 180deg, ${s.color} 0 ${180 + w}deg, transparent 0` : '';
    const beam = a ? `<div class="site-beam" style="background:conic-gradient(from ${a.azimuth_deg - w / 2}deg, ${s.color} ${w}deg, transparent 0${back})"></div>` : '';
    return L.divIcon({ className: '', html: `${beam}<div class="site-icon${s.id === selectedSite ? ' sel' : ''}" style="background:${s.color}"></div>`, iconSize: [18, 18], iconAnchor: [9, 9] });
  }
  // Recalcule la forme des antennes choisies par modèle (elle dépend de la polarisation).
  function applyAntennaModels() {
    for (const s of state.sites) {
      const m = ANTENNA_MODELS[s.antenna_model];
      if (!m || !s.antenna) continue;
      const [pattern, h_beamwidth_deg, v_beamwidth_deg, front_back_db] = m[1](state.radio.polarization === 'horizontal');
      Object.assign(s.antenna, { pattern, h_beamwidth_deg, v_beamwidth_deg, front_back_db });
      syncMarker(s);
    }
  }
  // `s.power_dbm` est la puissance à l'entrée de l'antenne ; sans antenne (0 dBi), c'est la PIRE.
  const eirp = s => s.power_dbm + (s.antenna?.gain_dbi ?? 0);
  function txParams(s) {
    const { gain_dbi, ...tx_antenna } = s.antenna || {};
    return { eirp_dbm: eirp(s), tx_antenna: s.antenna ? tx_antenna : null };
  }
  function antennaFields(s) {
    const a = s.antenna, opt = (v, label, sel) => `<option value="${esc(v)}"${sel ? ' selected' : ''}>${esc(label)}</option>`;
    const model = a ? s.antenna_model || 'custom' : '';
    const omni = a?.pattern === 'omni';
    return `<label>Antenne</label>
          <select data-f="antenna_model">${opt('', 'Isotrope (0 dBi)', model === '')}${Object.entries(ANTENNA_MODELS).map(([k, [g]]) =>
            opt(k, `${k} · ~${fmt(g, g % 1 ? 1 : 0)} dBi`, model === k)).join('')}${opt('custom', 'Personnalisée', model === 'custom')}</select>
          ${a ? `<div class="card-fields">
            <div><label>Diagramme</label><select data-f="pattern">${Object.entries(PATTERNS).map(([k, l]) => opt(k, l, a.pattern === k)).join('')}</select></div>
            ${ANTENNA.filter(([k]) => !omni || (k !== 'azimuth_deg' && k !== 'h_beamwidth_deg')).map(([k, label, , lo, hi]) =>
              `<div><label>${k === 'front_back_db' && a.pattern !== 'directional' ? 'Attén. max (dB)' : label}</label><input type="number" data-f="${k}" value="${a[k]}" min="${lo}" max="${hi}" step="any"></div>`).join('')}
          </div>
          <p class="hint"><b>PIRE max : ${fmt(eirp(s))} dBm</b> (puissance + gain ; déduisez les pertes de câble de la puissance). Valeurs typiques, à ajuster avec la fiche de l'antenne.</p>` : ''}`;
  }
  function syncMarker(s) {
    let m = markers.get(s.id);
    if (!m) {
      m = L.marker([s.lat, s.lon], { draggable: true, icon: siteIcon(s), zIndexOffset: 1000 }).addTo(map);
      m.bindTooltip(esc(s.name), { permanent: true, direction: 'right', offset: [10, 0], className: 'site-label' });
      m.on('dragend', () => {
        const ll = m.getLatLng();
        Object.assign(s, { lat: ll.lat, lon: ll.lng });
        save(); renderSites();
      });
      m.on('click', () => { selectSite(s.id); showTab('sites'); });
      markers.set(s.id, m);
    }
    m.setLatLng([s.lat, s.lon]);
    m.setIcon(siteIcon(s));
    m.setTooltipContent(esc(s.name));
  }
  function addSite(p, extra = {}) {
    const n = state.sites.length;
    const s = { id: uid(), name: `Site ${n + 1}`, lat: p.lat, lon: p.lon, height_m: 20, power_dbm: state.radio.default_eirp_dbm, color: SITE_COLORS[n % SITE_COLORS.length], ...extra };
    state.sites.push(s);
    save(); selectSite(s.id);
    toast(`${s.name} ajouté.`, 'ok');
  }
  function selectSite(id) {
    selectedSite = id;
    state.sites.forEach(syncMarker);
    renderSites();
    const el = $(`#site-list li[data-id="${id}"]`);
    el?.scrollIntoView({ block: 'nearest' });
  }
  function deleteSite(id) {
    const s = state.sites.find(x => x.id === id);
    if (!s || !confirm(`Supprimer « ${s.name} » ?`)) return;
    state.sites = state.sites.filter(x => x.id !== id);
    markers.get(id)?.remove(); markers.delete(id);
    save(); renderSites();
  }
  function renderSites() {
    const ul = $('#site-list');
    if (!state.sites.length) {
      ul.innerHTML = '<li class="empty">Aucun site. Ajoutez un émetteur sur la carte.</li>';
    } else {
      ul.innerHTML = state.sites.map(s => `
        <li data-id="${s.id}" class="${s.id === selectedSite ? 'selected' : ''}">
          <div class="card-head"><span class="swatch" style="background:${s.color}"></span>
            <input class="name" data-f="name" value="${esc(s.name)}" aria-label="Nom du site"></div>
          <div class="mono muted">${s.lat.toFixed(5)}, ${s.lon.toFixed(5)}</div>
          <div class="card-fields">
            <div><label>Hauteur (m)</label><input type="number" data-f="height_m" value="${s.height_m}" min="0.5" max="3000" step="0.5"></div>
            <div><label>Puiss. (dBm)</label><input type="number" data-f="power_dbm" value="${s.power_dbm}" step="0.1"></div>
            <div><label>Couleur</label><input type="color" data-f="color" value="${s.color}"></div>
          </div>
          ${antennaFields(s)}
          <div class="card-actions small">
            <button data-a="center">Centrer</button><button data-a="link">Liaison</button>
            <button data-a="coverage">Couverture</button><button data-a="delete" class="danger">Supprimer</button>
          </div>
        </li>`).join('');
    }
    for (const sel of ['#link-tx', '#link-rx-sitesel', '#cov-site']) {
      const el = $(sel), prev = el.value;
      el.innerHTML = state.sites.map(s => `<option value="${s.id}">${esc(s.name)}</option>`).join('') || '<option value="">(aucun site)</option>';
      if (state.sites.some(s => s.id === prev)) el.value = prev;
      else if (selectedSite && sel !== '#link-rx-sitesel') el.value = selectedSite;
    }
    updateEstimate();
  }
  $('#site-list').addEventListener('change', e => {
    const li = e.target.closest('li[data-id]'), f = e.target.dataset.f;
    if (!li || !f) return;
    const s = state.sites.find(x => x.id === li.dataset.id);
    let v = e.target.value;
    if (f === 'height_m' || f === 'power_dbm') { v = parseFloat(v); if (!isFinite(v)) return; }
    const ant = ANTENNA.find(a => a[0] === f);
    if (f === 'antenna_model') {
      s.antenna = v ? s.antenna || makeAntenna() : null;
      s.antenna_model = Object.hasOwn(ANTENNA_MODELS, v) ? v : null;
      if (s.antenna_model) s.antenna.gain_dbi = ANTENNA_MODELS[v][0];
      applyAntennaModels();
    } else if (f === 'pattern') { s.antenna.pattern = v; s.antenna_model = null; }
    else if (ant) {
      v = parseFloat(v);
      if (v >= ant[3] && v <= ant[4]) {
        s.antenna[f] = v;
        if (!['azimuth_deg', 'downtilt_deg', 'gain_dbi'].includes(f)) s.antenna_model = null; // forme modifiée
      } else toast(`${ant[1]} : entre ${ant[3]} et ${ant[4]}.`, 'error');
    } else s[f] = v;
    save(); syncMarker(s); renderSites();
  });
  $('#site-list').addEventListener('click', e => {
    const li = e.target.closest('li[data-id]');
    if (!li) return;
    const id = li.dataset.id, a = e.target.dataset.a, s = state.sites.find(x => x.id === id);
    if (!a) { if (selectedSite !== id && e.target.tagName !== 'INPUT') selectSite(id); return; }
    if (a === 'center') map.setView([s.lat, s.lon], Math.max(map.getZoom(), 12));
    if (a === 'delete') deleteSite(id);
    if (a === 'link') { $('#link-tx').value = id; showTab('link'); }
    if (a === 'coverage') { $('#cov-site').value = id; showTab('coverage'); updateEstimate(); }
  });
  $('#btn-add-site').addEventListener('click', () => setMode(mode === 'add-site' ? null : 'add-site'));
  $('#btn-export-sites').addEventListener('click', () => {
    download(new Blob([JSON.stringify({ format: 'itm-sites', version: 1, sites: state.sites, radio: state.radio }, null, 2)], { type: 'application/json' }), 'sites-itm.json');
  });
  $('#file-import').addEventListener('change', async e => {
    const f = e.target.files[0];
    e.target.value = '';
    if (!f) return;
    try {
      const j = JSON.parse(await f.text());
      const list = Array.isArray(j) ? j : j.sites;
      if (!Array.isArray(list)) throw new Error('fichier sans liste "sites"');
      let n = 0;
      for (const s of list) {
        if (!isFinite(s.lat) || !isFinite(s.lon)) continue;
        const power = s.power_dbm ?? s.eirp_dbm; // ancien nom
        state.sites.push({
          id: uid(), name: String(s.name || `Site ${state.sites.length + 1}`), lat: +s.lat, lon: +s.lon,
          height_m: isFinite(s.height_m) ? +s.height_m : 20, power_dbm: isFinite(power) ? +power : state.radio.default_eirp_dbm,
          color: /^#[0-9a-f]{6}$/i.test(s.color) ? s.color : SITE_COLORS[state.sites.length % SITE_COLORS.length],
          antenna: s.antenna ? makeAntenna(s.antenna, s.antenna_model) : null,
          antenna_model: Object.hasOwn(ANTENNA_MODELS, s.antenna_model) ? s.antenna_model : null,
        });
        n++;
      }
      if (j.radio && confirm('Le fichier contient aussi des paramètres radio. Les appliquer ?')) { state.radio = { ...DEFAULT_RADIO, ...j.radio }; loadRadioForm(); }
      applyAntennaModels();
      save(); state.sites.forEach(syncMarker); renderSites();
      toast(`${n} site(s) importé(s).`, 'ok');
      if (n) map.fitBounds(L.latLngBounds(state.sites.map(s => [s.lat, s.lon])).pad(0.2));
    } catch (err) { toast('Import impossible : ' + err.message, 'error'); }
  });

  // ---------------------------------------------------------------- liaison
  let rxMode = 'point', rxMarker = null, linkLine = null, profileCursor = null, profile = null;
  function setRxMode(m) {
    rxMode = m;
    $$('#link-rx-mode button').forEach(b => b.classList.toggle('active', b.dataset.v === m));
    $('#link-rx-point').hidden = m !== 'point';
    $('#link-rx-site').hidden = m !== 'site';
  }
  $$('#link-rx-mode button').forEach(b => b.addEventListener('click', () => setRxMode(b.dataset.v)));
  function setRxPoint(p) {
    rxPoint = p;
    $('#rx-coords').textContent = `${p.lat.toFixed(5)}, ${p.lon.toFixed(5)}`;
    const icon = L.divIcon({ className: '', html: '<div class="rx-icon"></div>', iconSize: [12, 12], iconAnchor: [6, 6] });
    if (!rxMarker) {
      rxMarker = L.marker([p.lat, p.lon], { icon, draggable: true }).addTo(map);
      rxMarker.on('dragend', () => { const ll = rxMarker.getLatLng(); setRxPoint({ lat: ll.lat, lon: ll.lng }); computeLink(); });
    } else rxMarker.setLatLng([p.lat, p.lon]);
  }
  $('#btn-pick-rx').addEventListener('click', () => setMode('pick-rx'));

  async function computeLink() {
    const tx = state.sites.find(s => s.id === $('#link-tx').value);
    if (!tx) { toast('Choisissez un site émetteur (onglet Sites).', 'error'); return; }
    let rx;
    if (rxMode === 'site') {
      const s = state.sites.find(x => x.id === $('#link-rx-sitesel').value);
      if (!s || s.id === tx.id) { toast('Choisissez un récepteur différent de l\'émetteur.', 'error'); return; }
      rx = { lat: s.lat, lon: s.lon };
    } else {
      if (!rxPoint) { setMode('pick-rx'); return; }
      rx = rxPoint;
    }
    const hr = num($('#link-rx-h'));
    const body = { ...radioParams(), tx: { lat: tx.lat, lon: tx.lon, height_m: tx.height_m }, rx: { ...rx, height_m: hr }, ...txParams(tx), include_profile: true };
    const btn = $('#btn-link');
    btn.disabled = true;
    btn.innerHTML = '<span class="spinner"></span> Calcul…';
    try {
      const j = await (await api('/v1/p2p', { method: 'POST', body: JSON.stringify(body) })).json();
      linkLine?.remove();
      linkLine = L.polyline(greatCircle(tx, rx, 64), { color: tx.color, weight: 3, opacity: 0.85, dashArray: '6 4' }).addTo(map);
      profile = { elev: j.profile.elevations_m, top: j.profile.obstacles_m, step: j.profile.step_m, ht: tx.height_m, hr, f: body.frequency_mhz, clutter: body.clutter_height_m, tx, rx };
      const clr = fresnelClearance(profile);
      renderLinkResult(j, tx, clr);
      openProfile();
    } catch (err) {
      toast('Liaison : ' + err.message, 'error');
    } finally {
      btn.disabled = false;
      btn.textContent = 'Calculer la liaison';
    }
  }
  $('#btn-link').addEventListener('click', computeLink);

  function renderLinkResult(j, tx, clr) {
    const [gLabel, gCls] = GEOM[j.path_geometry] || [j.path_geometry, ''];
    const fCls = clr.min >= 0.6 ? 'ok' : clr.min >= 0 ? 'warn' : 'bad';
    const head = j.rx_power_dbm != null
      ? `<div class="muted">Puissance reçue</div><div class="v">${fmt(j.rx_power_dbm)} dBm</div><div class="muted">PIRE max ${fmt(eirp(tx))} dBm · gain RX ${fmt(state.radio.rx_gain_dbi)} dBi</div>`
      : `<div class="muted">Affaiblissement</div><div class="v">${fmt(j.path_loss_db)} dB</div>`;
    const warnings = [missingNote(j.missing_tiles), ...j.warnings.messages].filter(Boolean);
    $('#link-result').innerHTML = `
      <div class="result">
        <div class="big">${head}</div>
        <table>
          <tr><td>Distance</td><td>${fmt(j.distance_km, 2)} km</td></tr>
          <tr><td>Azimut</td><td>${fmt(j.bearing_deg)}°</td></tr>
          <tr><td>Affaiblissement ITM</td><td>${fmt(j.path_loss_db)} dB</td></tr>
          <tr><td>Espace libre</td><td>${fmt(j.free_space_loss_db)} dB</td></tr>
          <tr><td>Pertes en excès</td><td>${fmt(j.excess_loss_db)} dB</td></tr>
          <tr><td>Angle de départ</td><td>${fmt(j.departure_angle_deg)}°</td></tr>
          ${j.tx_antenna_attenuation_db != null ? `<tr><td>Atténuation antenne TX</td><td>${fmt(j.tx_antenna_attenuation_db)} dB</td></tr>` : ''}
          <tr><td>Champ</td><td>${fmt(j.field_strength_dbuvm)} dBµV/m</td></tr>
          <tr><td>Géométrie du trajet</td><td><span class="badge ${gCls}">${gLabel}</span></td></tr>
          <tr><td>Dégagement Fresnel min.</td><td><span class="badge ${fCls}">${clr.min < 0 ? 'Obstrué' : fmt(clr.min * 100, 0) + ' % F1'}</span></td></tr>
          <tr><td>Mode ITM</td><td>${MODE_FR[j.mode] || j.mode}</td></tr>
          <tr><td>Altitude sol TX / RX</td><td>${fmt(j.tx_ground_m, 0)} / ${fmt(j.rx_ground_m, 0)} m</td></tr>
          <tr><td>Irrégularité Δh</td><td>${fmt(j.intermediate.delta_h_m, 0)} m</td></tr>
        </table>
        ${warnings.length ? `<div class="warnings">⚠ ${warnings.map(esc).join('<br>⚠ ')}</div>` : ''}
      </div>`;
  }

  // Grand cercle (pour tracer la liaison et positionner le curseur du profil)
  function interp(a, b, f) {
    const r = Math.PI / 180, p1 = a.lat * r, l1 = a.lon * r, p2 = b.lat * r, l2 = b.lon * r;
    const d = 2 * Math.asin(Math.sqrt(Math.sin((p2 - p1) / 2) ** 2 + Math.cos(p1) * Math.cos(p2) * Math.sin((l2 - l1) / 2) ** 2));
    if (d < 1e-12) return [a.lat, a.lon];
    const A = Math.sin((1 - f) * d) / Math.sin(d), B = Math.sin(f * d) / Math.sin(d);
    const x = A * Math.cos(p1) * Math.cos(l1) + B * Math.cos(p2) * Math.cos(l2);
    const y = A * Math.cos(p1) * Math.sin(l1) + B * Math.cos(p2) * Math.sin(l2);
    const z = A * Math.sin(p1) + B * Math.sin(p2);
    return [Math.atan2(z, Math.hypot(x, y)) / r, Math.atan2(y, x) / r];
  }
  const greatCircle = (a, b, n) => Array.from({ length: n + 1 }, (_, i) => interp(a, b, i / n));

  // ---------------------------------------------------------------- profil de terrain
  const RE_EFF = 6371000 * 4 / 3;
  function profileSeries(p) {
    const n = p.elev.length - 1, D = n * p.step, lambda = 299.792458 / p.f;
    const z0 = p.elev[0] + p.ht, z1 = p.elev[n] + p.hr;
    const xs = [], sol = [], ter = [], los = [], r1 = [];
    for (let i = 0; i <= n; i++) {
      const x = i * p.step;
      xs.push(x);
      const bulge = x * (D - x) / (2 * RE_EFF);
      sol.push(p.elev[i] + bulge);
      ter.push(p.top[i] + bulge);
      los.push(z0 + (z1 - z0) * x / D);
      r1.push(Math.sqrt(lambda * x * (D - x) / D));
    }
    return { xs, sol, ter, los, r1, D, n };
  }
  function fresnelClearance(p) {
    const s = profileSeries(p);
    let min = Infinity, at = 0;
    for (let i = 1; i < s.n; i++) {
      if (s.r1[i] <= 0) continue;
      const c = (s.los[i] - s.ter[i]) / s.r1[i];
      if (c < min) { min = c; at = s.xs[i]; }
    }
    return { min: isFinite(min) ? min : 1, at };
  }
  function openProfile() {
    $('#profile-panel').hidden = false;
    $('#mapwrap').classList.add('with-profile');
    map.invalidateSize();
    drawProfile();
  }
  $('#btn-profile-close').addEventListener('click', () => {
    $('#profile-panel').hidden = true;
    $('#mapwrap').classList.remove('with-profile');
    profileCursor?.remove(); profileCursor = null;
    map.invalidateSize();
  });
  function niceStep(range, target) {
    const raw = range / target, p = 10 ** Math.floor(Math.log10(raw)), m = raw / p;
    return (m < 1.5 ? 1 : m < 3 ? 2 : m < 7 ? 5 : 10) * p;
  }
  function drawProfile(hoverX) {
    if (!profile) return;
    const cv = $('#profile'), dpr = window.devicePixelRatio || 1;
    const W = cv.clientWidth, H = cv.clientHeight;
    if (!W || !H) return;
    cv.width = W * dpr; cv.height = H * dpr;
    const ctx = cv.getContext('2d');
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, W, H);
    const s = profileSeries(profile);
    const pad = { l: 52, r: 14, t: 10, b: 26 };
    let ymin = Infinity, ymax = -Infinity;
    for (let i = 0; i <= s.n; i++) {
      ymin = Math.min(ymin, s.sol[i], s.los[i] - s.r1[i]);
      ymax = Math.max(ymax, s.ter[i], s.los[i] + s.r1[i]);
    }
    const span = Math.max(ymax - ymin, 10);
    ymin -= span * 0.08; ymax += span * 0.08;
    const X = x => pad.l + (x / s.D) * (W - pad.l - pad.r);
    const Y = y => pad.t + (1 - (y - ymin) / (ymax - ymin)) * (H - pad.t - pad.b);
    // grille
    ctx.font = '11px system-ui, sans-serif'; ctx.fillStyle = '#6b7280'; ctx.strokeStyle = '#eef1f4'; ctx.lineWidth = 1;
    const ys = niceStep(ymax - ymin, 5);
    for (let y = Math.ceil(ymin / ys) * ys; y <= ymax; y += ys) {
      ctx.beginPath(); ctx.moveTo(pad.l, Y(y)); ctx.lineTo(W - pad.r, Y(y)); ctx.stroke();
      ctx.textAlign = 'right'; ctx.fillText(`${Math.round(y)} m`, pad.l - 6, Y(y) + 4);
    }
    const xsStep = niceStep(s.D / 1000, 8);
    for (let x = 0; x <= s.D / 1000 + 1e-9; x += xsStep) {
      ctx.beginPath(); ctx.moveTo(X(x * 1000), pad.t); ctx.lineTo(X(x * 1000), H - pad.b); ctx.stroke();
      ctx.textAlign = 'center'; ctx.fillText(`${+x.toFixed(2)} km`, X(x * 1000), H - 8);
    }
    // zone de Fresnel
    ctx.beginPath();
    for (let i = 0; i <= s.n; i++) ctx[i ? 'lineTo' : 'moveTo'](X(s.xs[i]), Y(s.los[i] + s.r1[i]));
    for (let i = s.n; i >= 0; i--) ctx.lineTo(X(s.xs[i]), Y(s.los[i] - s.r1[i]));
    ctx.closePath(); ctx.fillStyle = 'rgba(37,99,235,.10)'; ctx.fill();
    ctx.strokeStyle = 'rgba(37,99,235,.45)'; ctx.setLineDash([4, 3]); ctx.stroke(); ctx.setLineDash([]);
    // sursol (vert), puis terrain par-dessus
    for (const [ys, fill, line] of [...(profile.clutter ? [[s.ter, '#a9c99a', '#5b8a50']] : []), [s.sol, '#c8b99a', '#8a7650']]) {
      ctx.beginPath(); ctx.moveTo(X(0), H - pad.b);
      for (let i = 0; i <= s.n; i++) ctx.lineTo(X(s.xs[i]), Y(ys[i]));
      ctx.lineTo(X(s.D), H - pad.b); ctx.closePath();
      ctx.fillStyle = fill; ctx.fill(); ctx.strokeStyle = line; ctx.stroke();
    }
    // obstructions (terrain dans 60 % de F1)
    ctx.fillStyle = 'rgba(220,38,38,.75)';
    for (let i = 1; i < s.n; i++) {
      if (s.ter[i] > s.los[i] - 0.6 * s.r1[i]) ctx.fillRect(X(s.xs[i]) - 1, Y(s.ter[i]) - 1, Math.max(2, X(profile.step) - X(0)), 3);
    }
    // ligne de visée et antennes
    ctx.strokeStyle = '#1d4ed8'; ctx.lineWidth = 1.5;
    ctx.beginPath(); ctx.moveTo(X(0), Y(s.los[0])); ctx.lineTo(X(s.D), Y(s.los[s.n])); ctx.stroke();
    ctx.strokeStyle = '#111'; ctx.lineWidth = 2;
    ctx.beginPath(); ctx.moveTo(X(0), Y(s.ter[0])); ctx.lineTo(X(0), Y(s.los[0])); ctx.moveTo(X(s.D), Y(s.ter[s.n])); ctx.lineTo(X(s.D), Y(s.los[s.n])); ctx.stroke();
    // curseur
    if (hoverX != null) {
      const i = Math.max(0, Math.min(s.n, Math.round(hoverX / profile.step)));
      const x = X(s.xs[i]);
      ctx.strokeStyle = 'rgba(0,0,0,.4)'; ctx.lineWidth = 1;
      ctx.beginPath(); ctx.moveTo(x, pad.t); ctx.lineTo(x, H - pad.b); ctx.stroke();
      const clr = s.r1[i] > 0 ? (s.los[i] - s.ter[i]) / s.r1[i] * 100 : null;
      const lines = [`${fmt(s.xs[i] / 1000, 2)} km`, `sol ${fmt(profile.elev[i], 0)} m`, `visée ${fmt(s.los[i], 0)} m`, clr == null ? '' : `F1 ${fmt(clr, 0)} %`].filter(Boolean);
      const bw = 112, bh = lines.length * 15 + 8, bx = x + 8 + bw > W ? x - bw - 8 : x + 8;
      ctx.fillStyle = 'rgba(255,255,255,.95)'; ctx.strokeStyle = '#dfe3e8';
      ctx.fillRect(bx, pad.t + 4, bw, bh); ctx.strokeRect(bx, pad.t + 4, bw, bh);
      ctx.fillStyle = '#1d2430'; ctx.textAlign = 'left';
      lines.forEach((l, k) => ctx.fillText(l, bx + 6, pad.t + 18 + k * 15));
      const ll = interp(profile.tx, profile.rx, s.xs[i] / s.D);
      if (!profileCursor) profileCursor = L.circleMarker(ll, { radius: 5, color: '#111', weight: 2, fillColor: '#fff', fillOpacity: 1 }).addTo(map);
      else profileCursor.setLatLng(ll);
    }
  }
  $('#profile').addEventListener('mousemove', e => {
    if (!profile) return;
    const r = e.currentTarget.getBoundingClientRect();
    const D = (profile.elev.length - 1) * profile.step;
    const f = (e.clientX - r.left - 52) / (r.width - 52 - 14);
    drawProfile(Math.max(0, Math.min(1, f)) * D);
  });
  $('#profile').addEventListener('mouseleave', () => { drawProfile(); profileCursor?.remove(); profileCursor = null; });
  new ResizeObserver(() => drawProfile()).observe($('#profile'));

  // ---------------------------------------------------------------- couverture
  let covAbort = null;
  // Même géométrie que le serveur : grille calée sur les pixels GLO-90 (3" en latitude).
  const M_PER_DEG = 6371008.8 * Math.PI / 180;
  function glo90PixelDeg(lat) {
    const a = Math.abs(lat);
    const cols = a < 50 ? 1200 : a < 60 ? 800 : a < 70 ? 600 : a < 80 ? 400 : a < 85 ? 240 : 120;
    return [1 / 1200, 1 / cols];
  }
  function gridGeometry(lat, R, ds) {
    const [dlat0, dlon0] = glo90PixelDeg(lat);
    const dy = dlat0 * ds * M_PER_DEG, dx = dlon0 * ds * M_PER_DEG * Math.max(Math.cos(lat * Math.PI / 180), 0.01);
    const nLat = Math.ceil(R / dy), nLon = Math.ceil(R / dx);
    const radials = Math.min(Math.max(Math.ceil(2 * Math.PI * R / Math.min(dx, dy)), 8), info.limits.max_radials || 7200);
    return { w: 2 * nLon + 1, h: 2 * nLat + 1, dx, dy, radials, steps: nLat };
  }
  function updateEstimate() {
    const R = num($('#cov-radius')) * 1000, ds = +$('#cov-ds').value, lim = info.limits;
    const site = state.sites.find(s => s.id === $('#cov-site').value);
    const el = $('#cov-estimate'), btn = $('#btn-coverage');
    let err = '';
    if (!site) err = 'Ajoutez d\'abord un site.';
    else if (!(R > 0) || R / 1000 > lim.max_radius_km) err = `Rayon : 1 à ${lim.max_radius_km} km.`;
    const g = site && !err ? gridGeometry(site.lat, R, ds) : null;
    if (!err && Math.max(g.w, g.h) > lim.max_grid_side) err = `Grille trop grande (${g.w} × ${g.h} px, max ${lim.max_grid_side}). Réduisez le rayon ou choisissez un aperçu.`;
    if (err) { el.textContent = err; el.style.color = 'var(--danger)'; btn.disabled = true; return; }
    // Bilinéaire : ITM à tous les pas de chaque radiale. Par pixel : au plus un appel par
    // pixel du disque (un peu moins en bordure, où les radiales sont plus serrées que les pixels).
    const allSteps = g.radials * (g.steps - 1);
    const calls = $('#cov-interp').value === 'bilinear' ? allSteps : Math.min(allSteps, Math.PI * R * R / (g.dx * g.dy));
    el.style.color = '';
    el.textContent = `Pixel ${fmt(g.dy, 0)} × ${fmt(g.dx, 0)} m · grille ${g.w} × ${g.h} px · ${g.radials} radiales · ~${calls >= 1e6 ? fmt(calls / 1e6, 1) + ' M' : fmt(calls / 1e3, 0) + ' k'} appels ITM`;
    btn.disabled = !!covAbort;
  }
  ['#cov-radius', '#cov-ds', '#cov-site', '#cov-interp'].forEach(s => $(s).addEventListener('input', updateEstimate));

  const mercY = lat => Math.log(Math.tan(Math.PI / 4 + lat * Math.PI / 360));
  const invMercY = y => (2 * Math.atan(Math.exp(y)) - Math.PI / 2) * 180 / Math.PI;

  // Colorise la grille (EPSG:4326, lignes linéaires en latitude) en la reprojetant
  // ligne par ligne en Web Mercator pour un calage exact sous Leaflet.
  function renderLayer(ly) {
    const { width: W, height: H, data, bounds: b } = ly;
    const cv = ly.canvas || (ly.canvas = document.createElement('canvas'));
    cv.width = W; cv.height = H;
    const ctx = cv.getContext('2d'), img = ctx.createImageData(W, H), px = img.data;
    const yN = mercY(b.north), yS = mercY(b.south), dlat = (b.north - b.south) / H, span = ly.strong - ly.weak;
    for (let j = 0; j < H; j++) {
      const lat = invMercY(yN - (j + 0.5) * (yN - yS) / H);
      const r = Math.min(H - 1, Math.max(0, Math.floor((b.north - lat) / dlat)));
      const src = r * W, dst = j * W * 4;
      for (let i = 0; i < W; i++) {
        const v = data[src + i], o = dst + i * 4;
        const t = (v - ly.weak) / span;
        if (!(t >= 0)) { px[o + 3] = 0; continue; } // NaN ou sous le seuil : transparent
        const k = (t >= 1 ? 255 : (t * 255) | 0) * 3;
        px[o] = LUT[k]; px[o + 1] = LUT[k + 1]; px[o + 2] = LUT[k + 2]; px[o + 3] = 255;
      }
    }
    ctx.putImageData(img, 0, 0);
    cv.toBlob(blob => {
      const url = URL.createObjectURL(blob), old = ly.url;
      ly.url = url;
      if (ly.overlay) ly.overlay.setUrl(url);
      else {
        ly.overlay = L.imageOverlay(url, [[b.south, b.west], [b.north, b.east]], { opacity: ly.opacity, interactive: false });
        if (ly.visible) ly.overlay.addTo(map);
      }
      if (old) setTimeout(() => URL.revokeObjectURL(old), 1000);
    });
  }

  // Export PNG géoréférencé : lignes linéaires en latitude (EPSG:4326), sans la
  // reprojection Web Mercator qui sert uniquement à l'affichage Leaflet.
  function exportCoveragePng(ly) {
    const { width: W, height: H, data } = ly;
    const cv = document.createElement('canvas');
    cv.width = W; cv.height = H;
    const ctx = cv.getContext('2d'), img = ctx.createImageData(W, H), px = img.data;
    const span = ly.strong - ly.weak;
    for (let i = 0; i < W * H; i++) {
      const t = (data[i] - ly.weak) / span, o = i * 4;
      if (!(t >= 0)) continue; // NaN ou sous le seuil : transparent
      const k = (t >= 1 ? 255 : (t * 255) | 0) * 3;
      px[o] = LUT[k]; px[o + 1] = LUT[k + 1]; px[o + 2] = LUT[k + 2]; px[o + 3] = 255;
    }
    ctx.putImageData(img, 0, 0);
    const base = `couverture_${ly.site}_${ly.quantity}`;
    cv.toBlob(bl => { if (bl) download(bl, `${base}.png`); });
    const b = ly.bounds, dx = (b.east - b.west) / W, dy = (b.north - b.south) / H;
    // World file : taille du pixel, puis centre du pixel (0,0), coin nord-ouest.
    const pgw = [dx, 0, 0, -dy, b.west + dx / 2, b.north - dy / 2].join('\n') + '\n';
    download(new Blob([pgw], { type: 'text/plain' }), `${base}.pgw`);
  }

  async function computeCoverage() {
    const site = state.sites.find(s => s.id === $('#cov-site').value);
    if (!site) return;
    const output = $('#cov-output').value, q = QUANTITIES[output];
    const body = {
      ...radioParams(), tx: { lat: site.lat, lon: site.lon, height_m: site.height_m }, rx_height_m: num($('#cov-rx-h')),
      radius_km: num($('#cov-radius')), downsample: +$('#cov-ds').value, interp: $('#cov-interp').value, fast: +$('#cov-fast').value, output, ...txParams(site), format: 'i16',
    };
    // ITM sort de son domaine (horizon > 200 mrad) si une antenne est trop enfouie : 18 m au pas de 93 m.
    const maxBuried = 18 * body.downsample;
    const buried = body.clutter_height_m - Math.min(site.height_m, body.rx_height_m);
    if (buried > maxBuried) toast(`Sursol ${fmt(buried, 0)} m au-dessus d'une antenne : hors du domaine d'ITM, résultat peu fiable sur terre. Gardez moins de ${maxBuried} m d'écart.`, 'error');
    covAbort = new AbortController();
    const btn = $('#btn-coverage'), t0 = performance.now();
    btn.disabled = true;
    $('#btn-cov-cancel').hidden = false;
    const tick = setInterval(() => { btn.innerHTML = `<span class="spinner"></span> Calcul… ${((performance.now() - t0) / 1000).toFixed(0)} s`; }, 250);
    try {
      const r = await api('/v1/coverage', { method: 'POST', body: JSON.stringify(body), signal: covAbort.signal });
      const [west, south, east, north] = r.headers.get('x-bounds').split(',').map(Number);
      const W = +r.headers.get('x-width'), H = +r.headers.get('x-height');
      const stats = JSON.parse(r.headers.get('x-coverage-stats') || '{}');
      // Centièmes ; −32768 : pas de donnée. Une boucle : Float32Array.from est 20 fois plus lent.
      const raw = new Int16Array(await r.arrayBuffer());
      if (raw.length !== W * H) throw new Error('réponse incomplète');
      const data = new Float32Array(raw.length);
      let min = Infinity, max = -Infinity;
      for (let i = 0; i < raw.length; i++) {
        if (raw[i] === -32768) { data[i] = NaN; continue; }
        const v = data[i] = raw[i] / 100;
        if (v < min) min = v;
        if (v > max) max = v;
      }
      const ly = {
        id: uid(), name: `${site.name} · ${fmt(state.radio.frequency_mhz, 1)} MHz · ${body.radius_km} km${site.antenna && output !== 'path_loss' ? ` · ${site.antenna_model || 'antenne perso.'}${site.antenna.pattern === 'omni' ? '' : ` · az. ${fmt(site.antenna.azimuth_deg, 0)}°`}` : ''}${body.clutter_height_m ? ` · sursol ${body.clutter_height_m} m` : ''}${body.downsample > 1 ? ' · aperçu ×' + body.downsample : ''}`, site: site.name, color: site.color,
        req: body, quantity: output, unit: q.unit, bounds: { west, south, east, north }, width: W, height: H, data,
        weak: q.weak, strong: q.strong, opacity: 0.7, visible: true, min, max, stats, secs: (performance.now() - t0) / 1000,
      };
      layers.unshift(ly);
      renderLayer(ly);
      renderLayers();
      toast(`Couverture calculée : ${fmt(stats.itm_calls / 1e6, 2)} M appels ITM en ${fmt(ly.secs, 1)} s.`, 'ok');
      const missing = missingNote(stats.missing_tiles);
      if (missing) toast(missing, 'error');
    } catch (err) {
      if (err.name === 'AbortError') toast('Calcul annulé.');
      else toast('Couverture : ' + err.message, 'error');
    } finally {
      clearInterval(tick);
      covAbort = null;
      btn.textContent = 'Calculer la couverture';
      $('#btn-cov-cancel').hidden = true;
      updateEstimate();
    }
  }
  $('#btn-coverage').addEventListener('click', computeCoverage);
  $('#btn-cov-cancel').addEventListener('click', () => covAbort?.abort());

  function renderLayers() {
    const ul = $('#layer-list');
    if (!layers.length) { ul.innerHTML = '<li class="empty">Aucune couverture calculée.</li>'; return; }
    ul.innerHTML = layers.map(ly => `
      <li data-id="${ly.id}">
        <div class="card-head"><input type="checkbox" data-a="visible" ${ly.visible ? 'checked' : ''} title="Afficher">
          <span class="swatch" style="background:${ly.color}"></span><strong>${esc(ly.name)}</strong></div>
        <div class="legend" style="background:${GRADIENT}"></div>
        <div class="legend-labels"><span>${fmt(ly.weak, 0)}</span><span>${QUANTITIES[ly.quantity].label} (${ly.unit})</span><span>${fmt(ly.strong, 0)}</span></div>
        <div class="layer-ctrl">
          <span>Opacité</span><input type="range" data-a="opacity" min="0" max="1" step="0.05" value="${ly.opacity}">
          <span>Palette</span><div class="pair"><input type="number" data-a="weak" value="${ly.weak}" step="1" title="Valeur basse (en dessous : transparent)"><input type="number" data-a="strong" value="${ly.strong}" step="1" title="Valeur haute"></div>
        </div>
        <div class="hint">Valeurs ${fmt(ly.min, 1)} à ${fmt(ly.max, 1)} ${ly.unit} · ${ly.width}×${ly.height} px · ${fmt(ly.secs, 1)} s</div>
        <div class="card-actions small">
          <button data-a="zoom">Zoom</button><button data-a="geotiff">GeoTIFF</button><button data-a="png" title="PNG EPSG:4326 + fichier .pgw">PNG</button>
          <button data-a="delete" class="danger">Supprimer</button>
        </div>
      </li>`).join('');
  }
  const layerOf = el => layers.find(l => l.id === el.closest('li[data-id]')?.dataset.id);
  let paletteTimer = null;
  $('#layer-list').addEventListener('input', e => {
    const ly = layerOf(e.target), a = e.target.dataset.a;
    if (!ly) return;
    if (a === 'opacity') { ly.opacity = +e.target.value; ly.overlay?.setOpacity(ly.opacity); }
    if (a === 'visible') { ly.visible = e.target.checked; if (ly.visible) ly.overlay?.addTo(map); else ly.overlay?.remove(); }
    if (a === 'weak' || a === 'strong') {
      const v = parseFloat(e.target.value);
      if (!isFinite(v)) return;
      ly[a] = v;
      clearTimeout(paletteTimer);
      paletteTimer = setTimeout(() => {
        renderLayer(ly);
        const labels = e.target.closest('li').querySelector('.legend-labels').children;
        labels[0].textContent = fmt(ly.weak, 0); labels[2].textContent = fmt(ly.strong, 0);
      }, 200);
    }
  });
  $('#layer-list').addEventListener('click', async e => {
    const ly = layerOf(e.target), a = e.target.dataset.a;
    if (!ly || !a) return;
    const b = ly.bounds;
    if (a === 'zoom') map.fitBounds([[b.south, b.west], [b.north, b.east]]);
    if (a === 'delete') {
      ly.overlay?.remove();
      if (ly.url) URL.revokeObjectURL(ly.url);
      layers.splice(layers.indexOf(ly), 1);
      renderLayers();
    }
    if (a === 'png') exportCoveragePng(ly);
    if (a === 'geotiff') {
      e.target.disabled = true;
      e.target.innerHTML = '<span class="spinner" style="border-color:#ccc;border-top-color:#2563eb"></span>';
      try {
        const r = await api('/v1/coverage', { method: 'POST', body: JSON.stringify({ ...ly.req, format: 'geotiff' }) });
        download(await r.blob(), `couverture_${ly.site}_${ly.quantity}_${ly.req.frequency_mhz}MHz.tif`);
      } catch (err) { toast('GeoTIFF : ' + err.message, 'error'); }
      e.target.disabled = false;
      e.target.textContent = 'GeoTIFF';
    }
  });

  // Valeur sous le curseur (couche visible la plus haute) + altitude
  function layerValueAt(lat, lon) {
    for (const ly of layers) {
      if (!ly.visible) continue;
      const b = ly.bounds;
      if (lat < b.south || lat > b.north || lon < b.west || lon > b.east) continue;
      const r = Math.min(ly.height - 1, Math.floor((b.north - lat) / (b.north - b.south) * ly.height));
      const c = Math.min(ly.width - 1, Math.floor((lon - b.west) / (b.east - b.west) * ly.width));
      const v = ly.data[r * ly.width + c];
      if (v === v) return `${fmt(v, 1)} ${ly.unit}`;
    }
    return '';
  }
  let elevTimer = null, elevCtrl = null, lastMove = null;
  map.on('mousemove', e => {
    lastMove = e.latlng;
    $('#st-pos').textContent = `${e.latlng.lat.toFixed(5)}, ${e.latlng.lng.toFixed(5)}`;
    const v = layerValueAt(e.latlng.lat, e.latlng.lng);
    $('#st-val').textContent = v ? '· ' + v : '';
    clearTimeout(elevTimer);
    elevTimer = setTimeout(async () => {
      const ll = lastMove;
      elevCtrl?.abort();
      elevCtrl = new AbortController();
      try {
        const j = await (await fetch(`/v1/elevation?lat=${ll.lat}&lon=${ll.lng}`, { signal: elevCtrl.signal })).json();
        if (ll === lastMove && j.elevation_m != null) $('#st-elev').textContent = `· alt. ${fmt(j.elevation_m, 0)} m`;
      } catch { }
    }, 300);
  });

  // ---------------------------------------------------------------- paramètres radio
  const RF = { '#p-freq': 'frequency_mhz', '#p-pol': 'polarization', '#p-climate': 'climate', '#p-eps': 'epsilon', '#p-sigma': 'sigma',
    '#p-n0': 'n0', '#p-mdvar': 'mdvar', '#p-time': 'time', '#p-location': 'location', '#p-situation': 'situation',
    '#p-rxgain': 'rx_gain_dbi', '#p-eirp': 'default_eirp_dbm', '#p-clutter': 'clutter_height_m' };
  $('#band-preset').innerHTML = '<option value="">— Choisir —</option>' + BANDS.map((b, i) => `<option value="${i}">${b[0]}</option>`).join('');
  function loadRadioForm() {
    applyAntennaModels(); save(); renderSites();
    for (const [sel, k] of Object.entries(RF)) $(sel).value = state.radio[k];
    const g = `${state.radio.epsilon},${state.radio.sigma}`;
    $('#ground-preset').value = [...$('#ground-preset').options].some(o => o.value === g) ? g : 'custom';
    const bi = BANDS.findIndex(b => b[1] === state.radio.frequency_mhz);
    $('#band-preset').value = bi >= 0 ? String(bi) : '';
  }
  for (const [sel, k] of Object.entries(RF)) {
    $(sel).addEventListener('change', e => {
      const el = e.target;
      const v = el.tagName === 'SELECT' && k !== 'mdvar' ? el.value : parseFloat(el.value);
      if (typeof v === 'number' && !isFinite(v)) { el.value = state.radio[k]; return; }
      state.radio[k] = v;
      loadRadioForm();
    });
  }
  $('#band-preset').addEventListener('change', e => {
    const b = BANDS[+e.target.value];
    if (!b) return;
    state.radio.frequency_mhz = b[1];
    state.radio.polarization = b[2] || 'vertical';
    loadRadioForm();
  });
  $('#ground-preset').addEventListener('change', e => {
    if (e.target.value === 'custom') return;
    const [eps, sig] = e.target.value.split(',').map(Number);
    state.radio.epsilon = eps; state.radio.sigma = sig;
    loadRadioForm();
  });
  $('#btn-reset-radio').addEventListener('click', () => { state.radio = { ...DEFAULT_RADIO }; loadRadioForm(); });

  // ---------------------------------------------------------------- démarrage
  loadRadioForm();
  state.sites.forEach(syncMarker);
  renderSites();
  renderLayers();
  setRxMode('point');
  fetch('/v1/info').then(r => r.json()).then(j => {
    info = j;
    $('#version').textContent = `v${j.version}` + (j.dem.download ? '' : ' · MNE hors ligne');
    $('#cov-radius').max = j.limits.max_radius_km;
    updateEstimate();
  }).catch(() => toast('Serveur injoignable.', 'error'));
  if (!state.sites.length) showTab('sites');
})();
