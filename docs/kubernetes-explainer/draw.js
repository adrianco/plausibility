// Drawing for the Kubernetes simulator explainer: pure functions from a
// scenario's recorded run (window.K8S, written by scripts/k8s-explainer.py)
// and a time to SVG markup. No DOM access, so it can be tested in node.
(function (root) {
  'use strict';
  const ZONES = ['a', 'b', 'c'];
  const W = 1000, H = 640;
  const C = {
    text: '#e9eefb', mute: '#8d99b8', line: '#26314a', panel: '#10172a', panel2: '#161f36',
    blue: '#7aa2ff', mint: '#6ee7c8', amber: '#ffb86b', red: '#ff7b72', violet: '#c4a1ff',
    zone: { a: '#7aa2ff', b: '#6ee7c8', c: '#ffb86b' },
  };
  const DEC = { allow: C.mint, hold: C.amber, deny: C.red };
  const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
  const mmss = (t) => { const s = Math.max(0, Math.round(t)); return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`; };

  // Node lifecycles from the node events, plus the nodes the run starts with.
  function nodeTable(sc) {
    if (sc._nodes) return sc._nodes;
    const m = new Map();
    const get = (name, zone) => {
      if (!m.has(name)) m.set(name, { name, zone, id: +name.split('-')[2], created: null, ready: null, cordon: null, deleted: null, reason: null, spot: false });
      return m.get(name);
    };
    for (const n of sc.initial_nodes) { const x = get(n, n.split('-')[1]); x.created = -1e9; x.ready = -1e9; }
    for (const e of sc.nodes) {
      const x = get(e.node, e.zone);
      if (e.event === 'create') x.created = e.t;
      else if (e.event === 'ready') x.ready = e.t;
      else if (e.event === 'cordon') x.cordon = e.t;
      else if (e.event === 'interruption_notice') { x.cordon = e.t; x.spot = true; }
      else if (e.event === 'delete') { x.deleted = e.t; x.reason = e.params.reason || ''; }
    }
    for (const x of m.values()) if (x.created == null) { x.created = -1e9; x.ready = -1e9; }
    sc._nodes = [...m.values()].sort((a, b) => a.id - b.id);
    return sc._nodes;
  }

  const idx = (sc, t) => Math.max(0, Math.min(sc.grid.a.ready.length - 1, Math.floor(t / sc.step_s)));
  const at = (sc, z, key, t) => { const v = sc.grid[z][key]; return v ? v[idx(sc, t)] : null; };
  // Pods pending per zone from the truth (exact), not the 10 s gauge.
  function pendingAt(sc, z, t) {
    let p = 0;
    for (const [tt, zz, n] of sc.pending) { if (tt > t) break; if (zz === z) p = n; }
    return p;
  }

  // The state of one zone at time t: its nodes and where its pods sit.
  function zoneState(sc, z, t) {
    const slots = Math.max(1, Math.floor(sc.cluster.node_cpu / sc.cluster.pod_cpu + 1e-9));
    const FADE = 12;
    const nodes = nodeTable(sc).filter((n) => n.zone === z && n.created <= t && (n.deleted == null || t < n.deleted + FADE));
    const live = nodes.filter((n) => n.deleted == null || t < n.deleted);
    const holding = live.filter((n) => n.ready != null && n.ready <= t);
    // Pods bound = requested CPU / pod CPU (exact per zone); placement on
    // nodes is first fit in node order, an approximation of the scheduler.
    let bound = Math.round((at(sc, z, 'req', t) || 0) / sc.cluster.pod_cpu);
    const pods = new Map();
    for (const n of holding) { const k = Math.min(slots, bound); pods.set(n.name, k); bound -= k; }
    return {
      slots, pods,
      nodes: nodes.map((n) => {
        let st = 'ready';
        if (n.deleted != null && t >= n.deleted) st = n.reason === 'launch_failed' ? 'failed' : 'gone';
        else if (n.cordon != null && t >= n.cordon) st = n.spot ? 'notice' : 'cordon';
        else if (n.ready == null || t < n.ready) st = 'launching';
        return { ...n, st, k: pods.get(n.name) || 0, age: n.deleted != null ? t - n.deleted : 0 };
      }),
      ready: holding.length,
      launching: live.filter((n) => n.ready == null || n.ready > t).length,
      pending: pendingAt(sc, z, t),
      cpu: at(sc, z, 'hpa_cpu', t),
      conf: sc.hpa_conf[z][idx(sc, t)],
    };
  }

  function nodeBox(n, x, y, w, h, slots) {
    const col = { ready: C.blue, launching: C.mute, cordon: C.amber, notice: C.amber, failed: C.red, gone: C.mute }[n.st];
    const op = n.st === 'gone' || n.st === 'failed' ? Math.max(0.15, 1 - n.age / 12) : 1;
    const dash = n.st === 'launching' ? ' stroke-dasharray="4 3"' : '';
    let s = `<g opacity="${op.toFixed(2)}"><rect x="${x}" y="${y}" width="${w}" height="${h}" rx="5" fill="${C.panel2}" stroke="${col}" stroke-width="1.6"${dash}/>`;
    if (n.st === 'cordon' || n.st === 'notice') s += `<rect x="${x}" y="${y}" width="${w}" height="${h}" rx="5" fill="url(#hatch)"/>`;
    const cols = slots >= 8 ? 4 : slots >= 4 ? 2 : slots;
    const rows = Math.ceil(slots / cols);
    const pw = (w - 8) / cols, ph = (h - 8) / rows;
    for (let i = 0; i < slots; i++) {
      const cx = x + 4 + (i % cols) * pw, cy = y + 4 + Math.floor(i / cols) * ph;
      const on = i < n.k;
      s += `<rect x="${(cx + 1).toFixed(1)}" y="${(cy + 1).toFixed(1)}" width="${(pw - 2).toFixed(1)}" height="${(ph - 2).toFixed(1)}" rx="2" fill="${on ? C.zone[n.zone] : 'none'}" fill-opacity="${on ? 0.85 : 0}" stroke="${C.line}" stroke-width="0.8"/>`;
    }
    if (n.st === 'launching') s += `<text x="${x + w / 2}" y="${y + h / 2 + 3}" text-anchor="middle" font-size="${Math.min(10, w / 6.2).toFixed(1)}" fill="${C.text}">launching</text>`;
    if (n.st === 'failed') s += `<text x="${x + w / 2}" y="${y + h / 2 + 7}" text-anchor="middle" font-size="20" font-weight="700" fill="${C.red}">✕</text>`;
    if (n.st === 'notice') s += `<text x="${x + w - 9}" y="${y + 12}" text-anchor="middle" font-size="11" fill="${C.amber}">⚡</text>`;
    return s + '</g>';
  }

  function zonePanel(sc, z, t, x, y, w, h, focus) {
    const s0 = zoneState(sc, z, t);
    let s = `<rect x="${x}" y="${y}" width="${w}" height="${h}" rx="12" fill="${C.panel}" stroke="${focus ? C.mint : C.line}" stroke-width="${focus ? 2.2 : 1}"/>`;
    s += `<text x="${x + 12}" y="${y + 22}" font-size="15" font-weight="700" fill="${C.zone[z]}">zone ${z}</text>`;
    s += `<text x="${x + w - 12}" y="${y + 22}" text-anchor="end" font-size="12" fill="${C.mute}">${s0.ready} ready${s0.launching ? ` · ${s0.launching} launching` : ''}</text>`;
    // Node grid, sized to fit.
    const n = Math.max(1, s0.nodes.length);
    const gx = x + 10, gy = y + 32, gw = w - 20, gh = h - 100;
    let cols = Math.max(1, Math.ceil(Math.sqrt(n * gw / gh / 1.35)));
    let bw = Math.min(74, gw / cols - 6);
    let bh = bw / 1.35;
    while (Math.ceil(n / cols) * (bh + 6) > gh && cols < 30) { cols++; bw = gw / cols - 6; bh = bw / 1.35; }
    s0.nodes.forEach((nd, i) => {
      s += nodeBox(nd, gx + (i % cols) * (bw + 6), gy + Math.floor(i / cols) * (bh + 6), bw, bh, s0.slots);
    });
    // Pending pods.
    const py = y + h - 60;
    s += `<text x="${x + 12}" y="${py}" font-size="12" fill="${s0.pending ? C.amber : C.mute}">pending pods: <tspan font-weight="700">${s0.pending}</tspan></text>`;
    const show = Math.min(s0.pending, 36);
    for (let i = 0; i < show; i++) s += `<circle cx="${x + 16 + i * 8}" cy="${py + 11}" r="3" fill="${C.amber}"/>`;
    if (s0.pending > show) s += `<text x="${x + 16 + show * 8}" y="${py + 15}" font-size="11" fill="${C.amber}">+${s0.pending - show}</text>`;
    // What the HPA reads for payment here.
    if (s0.cpu != null) {
      const low = s0.conf != null && s0.conf < 255;
      s += `<text x="${x + 12}" y="${y + h - 14}" font-size="12" fill="${low ? C.amber : C.mute}">HPA reads payment CPU <tspan font-weight="700" fill="${low ? C.amber : C.text}">${Math.round(s0.cpu)}%</tspan>` +
        `${low ? ` · confidence <tspan font-weight="700">${s0.conf}</tspan>` : ''}</text>`;
    }
    return s;
  }

  // Everything that happened in [t0, t1] worth a mark on the timeline.
  function marks(sc, t0, t1, focus) {
    const out = [];
    for (const a of sc.actions) {
      if (a.t < t0 || a.t > t1 || a.controller === 'chaos') continue;
      const z = a.target.split('.').pop();
      if (a.controller === 'autoscaler' && z !== focus && a.decision === 'allow') continue;
      out.push({ lane: a.controller === 'karpenter' ? 0 : 1, t: a.t, up: a.action === 'provision' || a.action === 'scale_out', dec: a.decision || 'allow', a });
    }
    for (const a of sc.alerts) if (a.t >= t0 && a.t <= t1) out.push({ lane: 2, t: a.t, dec: a.decision, a });
    for (const m of sc.model) if (m.t >= t0 && m.t <= t1 && m.hazards.includes('model_mismatch') && m.controller === 'karpenter') out.push({ lane: 3, t: m.t, dec: 'model', a: m });
    return out;
  }

  function timeline(sc, t, t0, t1, focus, x, y, w, h) {
    const X = (tt) => x + 70 + (tt - t0) / (t1 - t0) * (w - 80);
    let s = `<rect x="${x}" y="${y}" width="${w}" height="${h}" rx="12" fill="${C.panel}" stroke="${C.line}"/>`;
    const cy = y + 14, ch = 120;
    // Ground truth: injections (red) and benign events (blue).
    let li = 0;
    for (const i of sc.injections) {
      if (i.end < t0 || i.start > t1) continue;
      const a = X(Math.max(t0, i.start)), b = X(Math.min(t1, i.end));
      s += `<rect x="${a}" y="${cy}" width="${Math.max(2, b - a)}" height="${ch}" fill="${C.red}" fill-opacity="0.10"/>`;
      s += `<text x="${a + 4}" y="${cy + 12 + 12 * li++}" font-size="10" fill="${C.red}">truth: ${esc(i.hazard)}${i.target ? ' on ' + esc(i.target) : ''}</text>`;
    }
    for (const e of sc.events) {
      if (e.end < t0 || e.start > t1) continue;
      const a = X(Math.max(t0, e.start)), b = X(Math.min(t1, e.end));
      s += `<rect x="${a}" y="${cy + ch - 12}" width="${Math.max(2, b - a)}" height="12" fill="${C.blue}" fill-opacity="0.18"/>`;
      s += `<text x="${a + 4}" y="${cy + ch - 3}" font-size="9.5" fill="${C.blue}">benign: ${esc(e.event)}</text>`;
    }
    // Pending pods per zone (focus zone bold), and its ready nodes dashed.
    let maxP = 4;
    for (const [tt, , n] of sc.pending) if (tt >= t0 && tt <= t1) maxP = Math.max(maxP, n);
    for (const z of ZONES) maxP = Math.max(maxP, pendingAt(sc, z, t0));
    const Y = (v) => cy + ch - 18 - v / maxP * (ch - 36);
    s += `<text x="${x + 10}" y="${cy + ch / 2}" font-size="11" fill="${C.mute}">pending</text><text x="${x + 10}" y="${cy + ch / 2 + 13}" font-size="11" fill="${C.mute}">pods</text>`;
    s += `<text x="${x + 62}" y="${Y(maxP) + 4}" text-anchor="end" font-size="10" fill="${C.mute}">${maxP}</text><text x="${x + 62}" y="${Y(0) + 4}" text-anchor="end" font-size="10" fill="${C.mute}">0</text>`;
    for (const z of ZONES) {
      let p = pendingAt(sc, z, t0), d = `M${X(t0)},${Y(p)}`;
      for (const [tt, zz, n] of sc.pending) {
        if (zz !== z || tt <= t0) continue;
        if (tt > Math.min(t, t1)) break;
        d += `H${X(tt)}V${Y(n)}`; p = n;
      }
      d += `H${X(Math.min(t, t1))}`;
      s += `<path d="${d}" fill="none" stroke="${C.zone[z]}" stroke-width="${z === focus ? 2.4 : 1.2}" stroke-opacity="${z === focus ? 1 : 0.55}"/>`;
    }
    // Lanes.
    const lanes = ['Karpenter', 'HPA', 'expected, not done', 'model filter'];
    const ly = (l) => cy + ch + 22 + l * 24;
    lanes.forEach((name, l) => {
      s += `<text x="${x + 10}" y="${ly(l) + 4}" font-size="11" fill="${C.mute}">${name}</text>`;
      s += `<line x1="${X(t0)}" x2="${X(t1)}" y1="${ly(l)}" y2="${ly(l)}" stroke="${C.line}"/>`;
    });
    for (const m of marks(sc, t0, t1, focus)) {
      if (m.t > t) continue;
      const mx = X(m.t), my = ly(m.lane), col = m.dec === 'model' ? C.violet : DEC[m.dec] || C.mute;
      if (m.lane <= 1) s += `<path d="${m.up ? `M${mx - 5},${my + 4}L${mx},${my - 5}L${mx + 5},${my + 4}Z` : `M${mx - 5},${my - 4}L${mx},${my + 5}L${mx + 5},${my - 4}Z`}" fill="${col}" fill-opacity="${m.dec === 'allow' ? 0.75 : 1}"/>`;
      else if (m.lane === 2) s += `<rect x="${mx - 4}" y="${my - 4}" width="8" height="8" fill="${col}"/>`;
      else s += `<path d="M${mx},${my - 6}L${mx + 6},${my}L${mx},${my + 6}L${mx - 6},${my}Z" fill="${col}"/>`;
    }
    // Axis and playhead.
    const step = (t1 - t0) > 900 ? 300 : (t1 - t0) > 400 ? 120 : 60;
    for (let tt = Math.ceil(t0 / step) * step; tt <= t1; tt += step) {
      s += `<text x="${X(tt)}" y="${y + h - 6}" text-anchor="middle" font-size="10" fill="${C.mute}">${mmss(tt)}</text>`;
    }
    if (t >= t0 && t <= t1) s += `<line x1="${X(t)}" x2="${X(t)}" y1="${cy}" y2="${y + h - 16}" stroke="${C.text}" stroke-width="1.2" stroke-opacity="0.7"/>`;
    return s;
  }

  // The decision worth reading at time t: the latest control hold, deny or
  // missing action so far in the window, else the latest model mismatch,
  // else the latest Karpenter action within `keep` seconds.
  function callout(sc, t, t0, t1, focus, keep) {
    const ms = marks(sc, t0, t1, focus).filter((m) => m.t <= t);
    const pick = (f) => ms.filter(f).slice(-1)[0];
    const m = pick((x) => x.dec === 'hold' || x.dec === 'deny') || pick((x) => x.dec === 'model') ||
      pick((x) => x.lane === 0 && t - x.t <= keep);
    if (!m) return null;
    const a = m.a;
    const params = a.params || {};
    const by = params.by != null ? ` ×${params.by}` : '';
    const who = m.lane === 3 ? 'model filter on ' + a.controller : m.lane === 2 ? 'control filter: ' + a.controller : a.controller;
    return {
      t: m.t, dec: m.dec, who, what: `${a.action}${by} ${a.target}`,
      hazards: a.hazards || [], reasons: (a.reasons || []).slice(0, 2),
    };
  }

  function render(sc, t, opts) {
    const o = Object.assign({ t0: 0, t1: sc.duration_s, focus: null, keep: 90 }, opts || {});
    let s = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${W} ${H}" font-family="system-ui,-apple-system,Segoe UI,Roboto,sans-serif" role="img" aria-label="Simulated cluster ${esc(sc.name)} at ${mmss(t)}">`;
    s += `<defs><pattern id="hatch" width="6" height="6" patternUnits="userSpaceOnUse" patternTransform="rotate(45)"><line x1="0" y1="0" x2="0" y2="6" stroke="${C.amber}" stroke-width="2" stroke-opacity="0.35"/></pattern></defs>`;
    s += `<text x="14" y="24" font-size="13" fill="${C.mute}">scenario <tspan fill="${C.text}" font-weight="700">${esc(sc.name)}</tspan> · seed 1 · nodes ${sc.cluster.node_cpu} CPU, pods ${sc.cluster.pod_cpu} CPU</text>`;
    const pw = 318, ph = 300;
    ZONES.forEach((z, i) => { s += zonePanel(sc, z, t, 14 + i * (pw + 9), 36, pw, ph, z === o.focus); });
    s += timeline(sc, t, o.t0, o.t1, o.focus, 14, 346, W - 28, H - 352);
    return s + '</svg>';
  }

  root.K8sDraw = { render, callout, zoneState, nodeTable, mmss, marks };
})(typeof window !== 'undefined' ? window : globalThis);
