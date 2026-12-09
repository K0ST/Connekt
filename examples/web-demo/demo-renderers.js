/**
 * Shared high-fidelity Canvas & SVG renderers reused across Connekt Web surfaces
 * (PC Web Debugger & Mobile H5 Companion `/m`).
 *
 * Pure ES Module, zero external dependencies, 100% aligned with `docs/design-system.md`.
 */

export const ARENA_COLORS = ['#FF5A1F', '#38BDF8', '#4ADE80', '#C084FC', '#FACC15', '#FB7185'];
export const ARENA_R = 0.044;
export const ARENA_ORB_R = 0.022;

export const PONG_COLORS = ['#FF5A1F', '#38BDF8', '#4ADE80', '#C084FC', '#FACC15'];
export const PONG_INSET = 0.046;
export const PONG_BALL_R = 0.017;

function escSvg(s) {
  return String(s).replace(/[&<>"']/g, (c) => ({
    '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
  }[c]));
}

function transportLabel(t) {
  const s = String(t || 'lan').toLowerCase();
  if (s === 'adb' || s === 'usbmux' || s === 'aoa') return 'USB';
  if (s === 'lan') return 'LAN';
  return s.toUpperCase().slice(0, 5);
}

export function platformKind(raw) {
  const s = String(raw || '').trim().toLowerCase();
  if (s === 'ios' || s === 'iphone' || s === 'ipad' || s === 'apple') return 'ios';
  if (s === 'android') return 'android';
  if (s === 'web' || s === 'browser' || s === 'h5') return 'web';
  if (s === 'pc' || s === 'desktop' || s === 'hub' || s === 'macos' || s === 'windows' || s === 'linux') return 'pc';
  return 'other';
}

export function platformLabel(raw) {
  const k = platformKind(raw);
  if (k === 'ios') return 'iOS';
  if (k === 'android') return 'Android';
  if (k === 'web') return 'Web';
  if (k === 'pc') return 'PC';
  return 'Device';
}

export function platformSvgInner(raw) {
  const k = platformKind(raw);
  if (k === 'ios') {
    return '<path fill="currentColor" stroke="none" d="M16.6 12.7c0-2.1 1.7-3.1 1.8-3.2-1-1.4-2.5-1.6-3.1-1.7-1.3-.1-2.5.8-3.2.8-.7 0-1.7-.8-2.8-.7-1.4 0-2.7.8-3.5 2.1-1.5 2.6-.4 6.4 1.1 8.5.7 1 1.6 2.2 2.7 2.1 1.1 0 1.5-.7 2.8-.7 1.3 0 1.7.7 2.8.7 1.2 0 1.9-1 2.6-2.1.8-1.2 1.2-2.3 1.2-2.4-.1 0-2.4-.9-2.4-3.3zM14.5 6.2c.6-.7 1-1.7.9-2.7-.9 0-1.9.6-2.5 1.3-.6.6-1 1.6-.9 2.6 1 .1 1.9-.5 2.5-1.2z"/>';
  }
  if (k === 'android') {
    return '<path fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" d="M7.2 5.2L9.4 9M16.8 5.2L14.6 9"/><path fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" d="M4.6 18.2v-2a7.4 7.4 0 0 1 14.8 0v2z"/><circle fill="currentColor" stroke="none" cx="9.1" cy="14.2" r="1.15"/><circle fill="currentColor" stroke="none" cx="14.9" cy="14.2" r="1.15"/>';
  }
  if (k === 'web') {
    return '<circle fill="none" stroke="currentColor" stroke-width="1.75" cx="12" cy="12" r="9.5"/><path fill="none" stroke="currentColor" stroke-width="1.75" d="M2.5 12h19M12 2.5a14.5 14.5 0 0 1 3.8 9.5A14.5 14.5 0 0 1 12 21.5 14.5 14.5 0 0 1 8.2 12 14.5 14.5 0 0 1 12 2.5z"/>';
  }
  if (k === 'pc') {
    return '<rect fill="none" stroke="currentColor" stroke-width="1.75" x="3" y="4" width="18" height="12" rx="2"/><path fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" d="M8 20h8M12 16v4"/>';
  }
  return '<rect fill="none" stroke="currentColor" stroke-width="1.75" x="6" y="2.5" width="12" height="19" rx="2"/><circle fill="currentColor" stroke="none" cx="12" cy="18" r="1"/>';
}

export function platformIconHtml(raw, size = 13) {
  const px = Math.max(1, Math.round(Number(size) || 13));
  return `<svg width="${px}" height="${px}" viewBox="0 0 24 24" style="display:inline-block;vertical-align:-2px;flex-shrink:0" aria-hidden="true">${platformSvgInner(raw)}</svg>`;
}

/**
 * Safely renders a whitelisted static platform icon plus untrusted text via `textContent`.
 * Never interpolates untrusted text into HTML markup.
 */
export function renderIconText(container, platform, size, text) {
  if (!container) return;
  const doc = container.ownerDocument || document;
  container.textContent = '';
  if (platform) {
    const iconWrap = doc.createElement('span');
    iconWrap.style.display = 'inline-flex';
    iconWrap.style.alignItems = 'center';
    iconWrap.innerHTML = platformIconHtml(platform, size);
    container.appendChild(iconWrap);
    container.appendChild(doc.createTextNode(' '));
  }
  const labelNode = doc.createElement('span');
  labelNode.textContent = String(text ?? '');
  container.appendChild(labelNode);
}

/**
 * Safely renders game score pills using DOM nodes and `textContent` (zero HTML interpolation).
 */
export function renderScoreStrip(container, entries, palette) {
  if (!container) return;
  const doc = container.ownerDocument || document;
  container.textContent = '';
  for (const p of entries) {
    const idx = Math.abs(Number(p.colorIdx) || 0) % palette.length;
    const col = palette[idx];
    const pill = doc.createElement('span');
    pill.className = 'score-pill';
    const dot = doc.createElement('span');
    dot.className = 'score-dot';
    dot.style.background = col;
    const scoreEl = doc.createElement('strong');
    scoreEl.textContent = String(p.score ?? 0);
    pill.appendChild(dot);
    pill.appendChild(doc.createTextNode(`${String(p.name ?? '')} `));
    pill.appendChild(scoreEl);
    container.appendChild(pill);
  }
}

/**
 * Validates an inbound `peer_alias` message so a sender can only update its own alias (`msg.src`).
 * Rejects messages that omit `msg.src`, originate from `"pc"`, or attempt to target another `peer_id`.
 */
export function parsePeerAliasUpdate(msgSrc, rawText) {
  const sender = typeof msgSrc === 'string' ? msgSrc.trim() : '';
  if (!sender || sender === 'pc') return null;
  let obj;
  try {
    obj = JSON.parse(String(rawText ?? ''));
  } catch {
    return null;
  }
  if (!obj || typeof obj !== 'object') return null;
  const claimed = typeof obj.peer_id === 'string' ? obj.peer_id.trim() : '';
  if (claimed && claimed !== sender) return null;
  const name = typeof obj.name === 'string' ? obj.name.trim() : '';
  if (!name) return null;
  return { peerId: sender, name };
}

/**
 * Resolves a peer display name from a `Map`-backed alias registry without ever hitting
 * `Object.prototype` keys (such as `toString`, `constructor`, or `__proto__`).
 */
export function resolvePeerDisplayName(aliasesMap, peer, fallbackId = '') {
  const peerId = peer && typeof peer.peer_id === 'string' ? peer.peer_id : String(fallbackId || '');
  const alias = aliasesMap instanceof Map ? aliasesMap.get(peerId) : undefined;
  const chosen =
    (typeof alias === 'string' && alias.trim()) ||
    (peer && typeof peer.app_name === 'string' && peer.app_name.trim()) ||
    (peer && typeof peer.model === 'string' && peer.model.trim()) ||
    peerId;
  return String(chosen || 'Unknown').trim();
}

/**
 * High-fidelity Ember Arena renderer (exact visual parity with PC Web UI):
 * - Radial ember ambiance, concentric radar rings, tactical dot matrix
 * - Shockwave rings, pulsing diamond gold orbs & glowing ember orbs
 * - Comet-trail bullets & charged plasma cannonballs with radial halos
 * - Directional cyber-craft ships (cannon barrel, circular chassis, chevron, live muzzle core, charge arc)
 * - Hit sparks, floating combat popups, screen shake, countdown & winner overlays
 */
export function drawEmberArena(canvas, stage, arena, nowMs, opts = {}) {
  if (!canvas || !stage) return;
  const dpr = Math.min(2, window.devicePixelRatio || 1);
  const w = stage.clientWidth;
  const h = stage.clientHeight;
  if (w < 10 || h < 10) return;
  if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
    canvas.width = Math.round(w * dpr);
    canvas.height = Math.round(h * dpr);
  }
  const ctx = canvas.getContext('2d');
  ctx.save();
  ctx.scale(dpr, dpr);

  const side = Math.min(w, h) - 12;
  const ox = (w - side) / 2;
  const oy = (h - side) / 2;
  const sx = arena.shake > 0 ? (Math.random() - 0.5) * arena.shake * 11 : 0;
  const sy = arena.shake > 0 ? (Math.random() - 0.5) * arena.shake * 11 : 0;

  ctx.fillStyle = '#09090D';
  ctx.fillRect(0, 0, w, h);
  ctx.translate(ox + sx, oy + sy);

  // Radial ember ambiance
  const bgGrad = ctx.createRadialGradient(side * 0.5, side * 0.5, side * 0.04, side * 0.5, side * 0.5, side * 0.65);
  bgGrad.addColorStop(0, 'rgba(255, 90, 31, 0.085)');
  bgGrad.addColorStop(1, 'rgba(9, 9, 13, 0)');
  ctx.fillStyle = bgGrad;
  ctx.fillRect(0, 0, side, side);

  // Concentric radar rings
  ctx.strokeStyle = 'rgba(255, 255, 255, 0.05)';
  ctx.lineWidth = 1;
  for (let i = 1; i <= 3; i++) {
    ctx.beginPath();
    ctx.arc(side / 2, side / 2, (side * 0.14) * i, 0, Math.PI * 2);
    ctx.stroke();
  }

  // Tactical dot matrix
  ctx.fillStyle = 'rgba(154, 154, 165, 0.18)';
  const step = side / 12;
  for (let gx = step; gx < side; gx += step) {
    for (let gy = step; gy < side; gy += step) {
      ctx.fillRect(gx - 0.75, gy - 0.75, 1.5, 1.5);
    }
  }
  ctx.strokeStyle = 'rgba(255, 90, 31, 0.28)';
  ctx.lineWidth = 1.5;
  ctx.strokeRect(1, 1, side - 2, side - 2);

  if (arena.waiting) {
    ctx.fillStyle = '#9A9AA5';
    ctx.font = '500 13px "Inter", -apple-system, sans-serif';
    ctx.textAlign = 'center';
    ctx.fillText(opts.waitingText || 'Open Ember Arena on PC to join live match', side / 2, side / 2);
    ctx.restore();
    return;
  }

  // Shockwave rings
  for (const rg of arena.rings) {
    ctx.beginPath();
    ctx.arc(rg.x * side, rg.y * side, rg.r * side, 0, Math.PI * 2);
    ctx.strokeStyle = rg.col;
    ctx.globalAlpha = Math.max(0, rg.life * 0.78);
    ctx.lineWidth = 2.6 * rg.life;
    ctx.stroke();
  }
  ctx.globalAlpha = 1;

  // Energy Orbs
  for (const orb of arena.orbs) {
    const px = orb.x * side;
    const py = orb.y * side;
    const pulse = 1 + Math.sin(nowMs * 0.008 + orb.id) * 0.14;
    const r = ARENA_ORB_R * side * pulse;
    const isGold = orb.val >= 3;
    const col = isGold ? '#FACC15' : '#FF5A1F';
    const halo = ctx.createRadialGradient(px, py, r * 0.1, px, py, r * 2.5);
    halo.addColorStop(0, isGold ? 'rgba(250, 204, 21, 0.55)' : 'rgba(255, 90, 31, 0.55)');
    halo.addColorStop(1, 'rgba(0, 0, 0, 0)');
    ctx.fillStyle = halo;
    ctx.beginPath();
    ctx.arc(px, py, r * 2.5, 0, Math.PI * 2);
    ctx.fill();

    ctx.save();
    ctx.translate(px, py);
    if (isGold) {
      ctx.rotate(nowMs * 0.003);
      ctx.fillStyle = col;
      ctx.beginPath();
      ctx.moveTo(0, -r * 1.15);
      ctx.lineTo(r * 0.9, 0);
      ctx.lineTo(0, r * 1.15);
      ctx.lineTo(-r * 0.9, 0);
      ctx.closePath();
      ctx.fill();
      ctx.strokeStyle = '#FFFBEB';
      ctx.lineWidth = 1.4;
      ctx.stroke();
    } else {
      ctx.fillStyle = col;
      ctx.beginPath();
      ctx.arc(0, 0, r * 0.78, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = '#FFF3EB';
      ctx.beginPath();
      ctx.arc(0, 0, r * 0.34, 0, Math.PI * 2);
      ctx.fill();
    }
    ctx.restore();
  }

  // Projectiles: Pulse Bullets & Charged Plasma Cannonballs
  for (const b of arena.bullets) {
    const col = b.power > 0 ? '#FACC15' : ARENA_COLORS[b.colorIdx % ARENA_COLORS.length];
    const bx = b.x * side;
    const by = b.y * side;
    const br = (b.r ?? (0.014 + b.power * 0.018)) * side;
    if (b.trail && b.trail.length > 1) {
      for (let i = 1; i < b.trail.length; i++) {
        const frac = i / b.trail.length;
        const p0 = b.trail[i - 1];
        const p1 = b.trail[i];
        ctx.beginPath();
        ctx.moveTo(p0.x * side, p0.y * side);
        ctx.lineTo(p1.x * side, p1.y * side);
        ctx.strokeStyle = b.power > 0 ? (frac > 0.6 ? '#FACC15' : '#FF5A1F') : col;
        ctx.globalAlpha = frac * 0.8;
        ctx.lineWidth = Math.max(2, br * 1.7 * frac);
        ctx.lineCap = 'round';
        ctx.stroke();
      }
      ctx.globalAlpha = 1;
    }
    const halo = ctx.createRadialGradient(bx, by, br * 0.2, bx, by, br * (b.power > 0 ? 3.0 : 2.2));
    halo.addColorStop(0, b.power > 0 ? 'rgba(250, 204, 21, 0.85)' : `${col}99`);
    halo.addColorStop(1, 'rgba(0,0,0,0)');
    ctx.fillStyle = halo;
    ctx.beginPath();
    ctx.arc(bx, by, br * (b.power > 0 ? 3.0 : 2.2), 0, Math.PI * 2);
    ctx.fill();

    ctx.fillStyle = col;
    ctx.beginPath();
    ctx.arc(bx, by, br, 0, Math.PI * 2);
    ctx.fill();
    ctx.fillStyle = '#FFFFFF';
    ctx.beginPath();
    ctx.arc(bx, by, br * 0.48, 0, Math.PI * 2);
    ctx.fill();
  }

  // Players: Directional Cyber-Craft with cannon barrel + live charging muzzle core
  for (const pl of arena.players) {
    const col = ARENA_COLORS[pl.colorIdx % ARENA_COLORS.length];
    const px = pl.x * side;
    const py = pl.y * side;
    const pr = ARENA_R * side;
    const isMe = opts.myPeerId && pl.id === opts.myPeerId;

    if (pl.trail && pl.trail.length > 2) {
      for (let i = 1; i < pl.trail.length; i++) {
        const frac = i / pl.trail.length;
        const p0 = pl.trail[i - 1];
        const p1 = pl.trail[i];
        ctx.beginPath();
        ctx.moveTo(p0.x * side, p0.y * side);
        ctx.lineTo(p1.x * side, p1.y * side);
        ctx.strokeStyle = p1.hot ? '#FACC15' : col;
        ctx.globalAlpha = frac * 0.36;
        ctx.lineWidth = Math.max(2, pr * 0.9 * frac);
        ctx.lineCap = 'round';
        ctx.stroke();
      }
      ctx.globalAlpha = 1;
    }

    const glow = ctx.createRadialGradient(px, py, pr * 0.25, px, py, pr * 2.1);
    glow.addColorStop(0, pl.hitFlash > 0.2 ? 'rgba(248, 113, 113, 0.65)' : `${col}55`);
    glow.addColorStop(1, 'rgba(0,0,0,0)');
    ctx.fillStyle = glow;
    ctx.beginPath();
    ctx.arc(px, py, pr * 2.1, 0, Math.PI * 2);
    ctx.fill();

    if (isMe) {
      ctx.beginPath();
      ctx.arc(px, py, pr + 4.5, 0, Math.PI * 2);
      ctx.strokeStyle = 'rgba(255, 255, 255, 0.35)';
      ctx.lineWidth = 1.2;
      ctx.setLineDash([4, 4]);
      ctx.stroke();
      ctx.setLineDash([]);
    }

    ctx.save();
    ctx.translate(px, py);
    ctx.rotate(pl.angle);

    // Cannon barrel protruding forward along +X
    ctx.fillStyle = '#1E1E26';
    ctx.strokeStyle = pl.hitFlash > 0.2 ? '#F87171' : col;
    ctx.lineWidth = 2;
    ctx.beginPath();
    ctx.roundRect(pr * 0.42, -pr * 0.26, pr * 0.85, pr * 0.52, 4);
    ctx.fill();
    ctx.stroke();

    // Main circular chassis
    ctx.fillStyle = pl.hitFlash > 0.4 ? '#3F1D22' : '#141418';
    ctx.beginPath();
    ctx.arc(0, 0, pr, 0, Math.PI * 2);
    ctx.fill();
    ctx.strokeStyle = pl.hitFlash > 0.2 ? '#FFFFFF' : col;
    ctx.lineWidth = pl.hitFlash > 0.2 ? 3.2 : 2.5;
    ctx.stroke();

    // Forward directional chevron inside hull
    ctx.fillStyle = col;
    ctx.beginPath();
    ctx.moveTo(pr * 0.58, 0);
    ctx.lineTo(-pr * 0.36, -pr * 0.44);
    ctx.lineTo(-pr * 0.14, 0);
    ctx.lineTo(-pr * 0.36, pr * 0.44);
    ctx.closePath();
    ctx.fill();

    // Live swelling Plasma Charge Orb at cannon muzzle
    if (pl.charge > 0.04) {
      const cr = pr * (0.25 + 0.52 * pl.charge) * (1 + Math.sin(nowMs * 0.03) * 0.12);
      const mx = pr * 1.32;
      const cg = ctx.createRadialGradient(mx, 0, cr * 0.15, mx, 0, cr * 2.4);
      cg.addColorStop(0, 'rgba(255, 255, 255, 0.95)');
      cg.addColorStop(0.45, 'rgba(250, 204, 21, 0.8)');
      cg.addColorStop(1, 'rgba(255, 90, 31, 0)');
      ctx.fillStyle = cg;
      ctx.beginPath();
      ctx.arc(mx, 0, cr * 2.4, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = '#FFFFFF';
      ctx.beginPath();
      ctx.arc(mx, 0, cr * 0.55, 0, Math.PI * 2);
      ctx.fill();
    }
    ctx.restore();

    // Charge progress arc around hull while holding
    if (pl.charge > 0.04) {
      ctx.beginPath();
      ctx.arc(px, py, pr + 6, -Math.PI / 2, -Math.PI / 2 + Math.PI * 2 * pl.charge);
      ctx.strokeStyle = pl.charge >= 0.95 ? '#FACC15' : '#FF5A1F';
      ctx.lineWidth = 2.6;
      ctx.stroke();
    }

    // Nameplate above ship (flip below if near top wall)
    ctx.font = '600 11px "Inter", sans-serif';
    ctx.textAlign = 'center';
    ctx.fillStyle = '#F4F4F6';
    const nameY = py - pr - 10 < 12 ? py + pr + 16 : py - pr - 10;
    ctx.fillText(pl.name, px, nameY);
  }

  // Sparks
  for (const pt of arena.particles) {
    ctx.fillStyle = pt.col;
    ctx.globalAlpha = Math.max(0, pt.life);
    ctx.beginPath();
    ctx.arc(pt.x * side, pt.y * side, pt.sz * pt.life, 0, Math.PI * 2);
    ctx.fill();
  }
  ctx.globalAlpha = 1;

  // Floating combat text
  ctx.font = '700 12.5px "JetBrains Mono", monospace';
  ctx.textAlign = 'center';
  for (const pp of arena.popups) {
    ctx.globalAlpha = Math.min(1, Math.max(0, pp.life));
    ctx.fillStyle = pp.col;
    ctx.fillText(pp.text, pp.x * side, pp.y * side);
  }
  ctx.globalAlpha = 1;

  if (arena.countdown > 0) {
    ctx.fillStyle = '#F4F4F6';
    ctx.font = `600 ${Math.round(side * 0.16)}px "Space Grotesk", sans-serif`;
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.fillText(String(arena.countdown), side / 2, side / 2);
    ctx.textBaseline = 'alphabetic';
  } else if (arena.winner) {
    ctx.fillStyle = '#FF5A1F';
    ctx.font = '600 18px "Space Grotesk", sans-serif';
    ctx.textAlign = 'center';
    ctx.fillText(`WINNER: ${arena.winner}`, side / 2, side / 2);
  }

  ctx.restore();
}

/**
 * High-fidelity Neon Pong renderer (exact visual parity with PC Web UI):
 * - Ambient neon court glow, center ring, dashed crosshairs, giant translucent Rally watermark
 * - 4 Walls: dashed colored goal rails for active players vs glowing solid bounce barriers with hit flash
 * - Rounded neon paddles with shadowBlur, inner crisp white core, Hyper Smash gold glow, edge labels
 * - Serve guide arrow, flying neon ball with comet trail & radial halo, shockwaves, sparks & popups
 */
export function drawNeonPong(canvas, stage, pong, nowMs, opts = {}) {
  if (!canvas || !stage) return;
  const dpr = Math.min(2, window.devicePixelRatio || 1);
  const w = stage.clientWidth;
  const h = stage.clientHeight;
  if (w < 10 || h < 10) return;
  if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
    canvas.width = Math.round(w * dpr);
    canvas.height = Math.round(h * dpr);
  }
  const ctx = canvas.getContext('2d');
  ctx.save();
  ctx.scale(dpr, dpr);

  const side = Math.min(w, h) - 12;
  const ox = (w - side) / 2;
  const oy = (h - side) / 2;
  const sx = pong.shake > 0 ? (Math.random() - 0.5) * pong.shake * 10 : 0;
  const sy = pong.shake > 0 ? (Math.random() - 0.5) * pong.shake * 10 : 0;

  ctx.fillStyle = '#09090D';
  ctx.fillRect(0, 0, w, h);
  ctx.translate(ox + sx, oy + sy);

  // Ambient court glow
  const glow = ctx.createRadialGradient(side * 0.5, side * 0.5, side * 0.05, side * 0.5, side * 0.5, side * 0.65);
  glow.addColorStop(0, pong.ball.hot > 0.6 ? 'rgba(250, 204, 21, 0.09)' : 'rgba(192, 132, 252, 0.08)');
  glow.addColorStop(1, 'rgba(9, 9, 13, 0)');
  ctx.fillStyle = glow;
  ctx.fillRect(0, 0, side, side);

  // Court geometry: center ring & dashed crosshairs
  ctx.strokeStyle = 'rgba(255, 255, 255, 0.06)';
  ctx.lineWidth = 1.2;
  ctx.beginPath();
  ctx.arc(side * 0.5, side * 0.5, side * 0.16, 0, Math.PI * 2);
  ctx.stroke();
  ctx.setLineDash([5, 7]);
  ctx.beginPath();
  ctx.moveTo(side * 0.08, side * 0.5);
  ctx.lineTo(side * 0.92, side * 0.5);
  ctx.moveTo(side * 0.5, side * 0.08);
  ctx.lineTo(side * 0.5, side * 0.92);
  ctx.stroke();
  ctx.setLineDash([]);

  if (pong.waiting) {
    ctx.fillStyle = '#9A9AA5';
    ctx.font = '500 13px "Inter", -apple-system, sans-serif';
    ctx.textAlign = 'center';
    ctx.fillText(opts.waitingText || 'Open Neon Pong on PC to start rally', side / 2, side / 2);
    ctx.restore();
    return;
  }

  // Giant translucent Rally watermark in court center
  if (pong.rally > 0) {
    ctx.font = `700 ${Math.round(side * 0.18)}px "JetBrains Mono", monospace`;
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.fillStyle = pong.rally >= 8 ? 'rgba(250, 204, 21, 0.14)' : 'rgba(255, 255, 255, 0.07)';
    ctx.fillText(String(pong.rally).padStart(2, '0'), side * 0.5, side * 0.5);
    ctx.textBaseline = 'alphabetic';
  }

  // 4 Walls: Active goal rail OR solid glowing barrier
  const edgeMap = [null, null, null, null];
  for (const pl of pong.paddles) edgeMap[pl.edge] = pl;
  const wallSegs = [
    [0.05, 0.014, 0.95, 0.014],
    [0.05, 0.986, 0.95, 0.986],
    [0.014, 0.05, 0.014, 0.95],
    [0.986, 0.05, 0.986, 0.95],
  ];
  for (let e = 0; e < 4; e++) {
    const [x1, y1, x2, y2] = wallSegs[e];
    const pl = edgeMap[e];
    ctx.beginPath();
    ctx.moveTo(x1 * side, y1 * side);
    ctx.lineTo(x2 * side, y2 * side);
    if (pl) {
      ctx.setLineDash([6, 6]);
      ctx.strokeStyle = `${PONG_COLORS[pl.colorIdx % PONG_COLORS.length]}55`;
      ctx.lineWidth = 2;
    } else {
      const fl = pong.wallFlash[e] || 0;
      ctx.setLineDash([]);
      ctx.strokeStyle = fl > 0.05 ? `rgba(226, 232, 240, ${0.45 + fl * 0.55})` : 'rgba(148, 163, 184, 0.34)';
      ctx.lineWidth = 3 + fl * 3;
    }
    ctx.stroke();
    ctx.setLineDash([]);
  }

  // Shockwaves
  for (const rg of pong.rings) {
    ctx.beginPath();
    ctx.arc(rg.x * side, rg.y * side, rg.r * side, 0, Math.PI * 2);
    ctx.strokeStyle = rg.col;
    ctx.globalAlpha = Math.max(0, rg.life * 0.78);
    ctx.lineWidth = 2.6 * rg.life;
    ctx.stroke();
  }
  ctx.globalAlpha = 1;

  // Active Paddles
  for (const pl of pong.paddles) {
    const col = pl.smashGlow > 0.05 ? '#FACC15' : PONG_COLORS[pl.colorIdx % PONG_COLORS.length];
    const isVert = pl.edge >= 2;
    const thick = 0.017 * side;
    const len = pl.halfLen * 2 * side;
    const cx = (pl.edge === 2 ? PONG_INSET : (pl.edge === 3 ? 1 - PONG_INSET : pl.pos)) * side;
    const cy = (pl.edge === 0 ? PONG_INSET : (pl.edge === 1 ? 1 - PONG_INSET : pl.pos)) * side;

    ctx.save();
    ctx.shadowColor = col;
    ctx.shadowBlur = pl.smashGlow > 0.05 ? 22 : 12;
    ctx.fillStyle = col;
    const rx = isVert ? cx - thick / 2 : cx - len / 2;
    const ry = isVert ? cy - len / 2 : cy - thick / 2;
    const rw = isVert ? thick : len;
    const rh = isVert ? len : thick;
    ctx.beginPath();
    ctx.roundRect(rx, ry, rw, rh, thick / 2);
    ctx.fill();

    ctx.shadowBlur = 0;
    ctx.fillStyle = '#FFFFFF';
    ctx.globalAlpha = pl.smashGlow > 0.05 ? 0.92 : 0.65;
    ctx.beginPath();
    ctx.roundRect(
      rx + (isVert ? thick * 0.28 : 6),
      ry + (isVert ? 6 : thick * 0.28),
      Math.max(2, rw - (isVert ? thick * 0.56 : 12)),
      Math.max(2, rh - (isVert ? 12 : thick * 0.56)),
      3,
    );
    ctx.fill();
    ctx.restore();

    ctx.font = '600 10.5px "Inter", sans-serif';
    ctx.fillStyle = 'rgba(244, 244, 246, 0.85)';
    ctx.textAlign = 'center';
    if (pl.edge === 0) ctx.fillText(pl.name, cx, cy + thick + 13);
    else if (pl.edge === 1) ctx.fillText(pl.name, cx, cy - thick - 7);
    else if (pl.edge === 2) { ctx.textAlign = 'left'; ctx.fillText(pl.name, cx + thick + 6, cy + 4); }
    else { ctx.textAlign = 'right'; ctx.fillText(pl.name, cx - thick - 6, cy + 4); }
  }

  // Serve guide arrow & Flying Neon Ball + Comet Trail
  const b = pong.ball;
  const bx = b.x * side;
  const by = b.y * side;
  const br = PONG_BALL_R * side;
  const bCol = b.hot > 0.7 ? '#FACC15' : PONG_COLORS[b.colorIdx % PONG_COLORS.length];

  if (b.serveTimer > 0 && pong.mode !== 'over') {
    const pulse = 0.55 + Math.sin(nowMs * 0.015) * 0.35;
    const ax = bx + Math.cos(b.serveAngle) * side * 0.11;
    const ay = by + Math.sin(b.serveAngle) * side * 0.11;
    ctx.strokeStyle = `rgba(255, 255, 255, ${pulse})`;
    ctx.lineWidth = 2.2;
    ctx.setLineDash([4, 4]);
    ctx.beginPath();
    ctx.moveTo(bx, by);
    ctx.lineTo(ax, ay);
    ctx.stroke();
    ctx.setLineDash([]);
  }

  if (b.trail && b.trail.length > 1) {
    for (let i = 1; i < b.trail.length; i++) {
      const frac = i / b.trail.length;
      const p0 = b.trail[i - 1];
      const p1 = b.trail[i];
      ctx.beginPath();
      ctx.moveTo(p0.x * side, p0.y * side);
      ctx.lineTo(p1.x * side, p1.y * side);
      ctx.strokeStyle = bCol;
      ctx.globalAlpha = frac * 0.72;
      ctx.lineWidth = Math.max(2, br * 1.6 * frac);
      ctx.lineCap = 'round';
      ctx.stroke();
    }
    ctx.globalAlpha = 1;
  }

  const bHalo = ctx.createRadialGradient(bx, by, br * 0.2, bx, by, br * 3.0);
  bHalo.addColorStop(0, `${bCol}CC`);
  bHalo.addColorStop(1, 'rgba(0,0,0,0)');
  ctx.fillStyle = bHalo;
  ctx.beginPath();
  ctx.arc(bx, by, br * 3.0, 0, Math.PI * 2);
  ctx.fill();
  ctx.fillStyle = bCol;
  ctx.beginPath();
  ctx.arc(bx, by, br, 0, Math.PI * 2);
  ctx.fill();
  ctx.fillStyle = '#FFFFFF';
  ctx.beginPath();
  ctx.arc(bx, by, br * 0.58, 0, Math.PI * 2);
  ctx.fill();

  // Sparks & popups
  for (const pt of pong.particles) {
    ctx.fillStyle = pt.col;
    ctx.globalAlpha = Math.max(0, pt.life);
    ctx.beginPath();
    ctx.arc(pt.x * side, pt.y * side, pt.sz * pt.life, 0, Math.PI * 2);
    ctx.fill();
  }
  ctx.globalAlpha = 1;
  ctx.font = '700 12.5px "JetBrains Mono", monospace';
  ctx.textAlign = 'center';
  for (const pp of pong.popups) {
    ctx.globalAlpha = Math.min(1, Math.max(0, pp.life));
    ctx.fillStyle = pp.col;
    ctx.fillText(pp.text, pp.x * side, pp.y * side);
  }
  ctx.globalAlpha = 1;

  if (pong.countdown > 0) {
    ctx.fillStyle = '#F4F4F6';
    ctx.font = `600 ${Math.round(side * 0.16)}px "Space Grotesk", sans-serif`;
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.fillText(String(pong.countdown), side / 2, side / 2);
    ctx.textBaseline = 'alphabetic';
  } else if (pong.winner) {
    ctx.fillStyle = '#FF5A1F';
    ctx.font = '600 18px "Space Grotesk", sans-serif';
    ctx.textAlign = 'center';
    ctx.fillText(`WINNER: ${pong.winner}`, side / 2, side / 2);
  }

  ctx.restore();
}

/**
 * Refined PC-matched Topology SVG renderer (mobile-friendly proportional viewBox):
 * - Subtle dot-grid canvas
 * - Rounded PC Hub card with monitor glyph + online count
 * - Smooth cubic Bezier edges with inline USB / LAN transport pills
 * - Rounded Peer device cards with status dot, YOU/SELECTED/ONLINE tag, Inter title, mono model
 * - Animated packet pulse dots traveling along the Bezier curve
 */
export function renderTopologySvg(svg, { peers, myPeerId, target, peerLabel, pulses = [], nowMs = performance.now() }) {
  if (!svg) return;
  const sorted = [...peers].sort((a, b) => {
    if (a.peer_id === myPeerId) return -1;
    if (b.peer_id === myPeerId) return 1;
    return peerLabel(a).toLowerCase().localeCompare(peerLabel(b).toLowerCase()) || a.peer_id.localeCompare(b.peer_id);
  });

  const count = sorted.length;
  const vbW = 420;
  const rowH = 78;
  const vbH = Math.max(210, count * rowH + 40);
  svg.setAttribute('viewBox', `0 0 ${vbW} ${vbH}`);

  const hubX = 72;
  const hubY = vbH / 2;
  const peerX = 316;
  const startY = count > 1 ? 56 : hubY;
  const stepY = count > 1 ? (vbH - 112) / (count - 1) : 0;

  let dots = '<g opacity="0.22" fill="var(--text-3)">';
  for (let gx = 20; gx < vbW; gx += 30) {
    for (let gy = 20; gy < vbH; gy += 30) {
      dots += `<circle cx="${gx}" cy="${gy}" r="1.05"/>`;
    }
  }
  dots += '</g>';

  let linksSvg = '';
  let nodesSvg = '';
  const peerPos = new Map();

  sorted.forEach((p, idx) => {
    const py = count === 1 ? hubY : startY + idx * stepY;
    peerPos.set(p.peer_id, { x: peerX, y: py });
    const isMe = p.peer_id === myPeerId;
    const isPicked = target === p.peer_id;
    const isActive = isPicked || target === '*';

    const sx = hubX + 56;
    const sy = hubY;
    const ex = peerX - 92;
    const ey = py;
    const cx1 = sx + (ex - sx) * 0.48;
    const cx2 = ex - (ex - sx) * 0.48;

    linksSvg += `<path d="M ${sx} ${sy} C ${cx1} ${sy}, ${cx2} ${ey}, ${ex} ${ey}" fill="none" stroke="${isActive ? 'var(--accent)' : 'var(--border-strong)'}" stroke-width="${isActive ? 2.2 : 1.5}" stroke-opacity="${isActive ? 0.9 : 0.65}"/>`;

    const mx = (sx + ex) / 2;
    const my = (sy + ey) / 2;
    const waiting = p.transports?.length === 0;
    const tr = waiting ? 'WAIT' : transportLabel(p.active_transport);
    linksSvg += `<rect x="${mx - 20}" y="${my - 9.5}" width="40" height="19" rx="9.5" fill="var(--surface-2)" stroke="${isActive ? 'var(--accent)' : 'var(--border)'}" stroke-opacity="${isActive ? 0.55 : 1}"/>`;
    linksSvg += `<text x="${mx}" y="${my + 3.5}" text-anchor="middle" font-family="var(--font-mono)" font-size="9.5" font-weight="500" fill="${isActive ? 'var(--accent-text)' : 'var(--text-2)'}">${escSvg(tr)}</text>`;

    const title = peerLabel(p).slice(0, 14);
    const modelRaw = String(p.model || '').trim();
    const sub = (modelRaw || platformLabel(p.platform)).slice(0, 20);
    const statusText = waiting ? 'RECONNECTING' : isMe ? 'THIS BROWSER' : (isPicked ? 'SELECTED' : 'ONLINE');
    const dotCol = isMe || waiting ? 'var(--accent)' : 'var(--success)';
    const iconCol = isPicked || isMe ? 'var(--accent-text)' : 'var(--text-2)';

    nodesSvg += `<g class="topo-node" data-topo-id="${escSvg(p.peer_id)}" transform="translate(${peerX - 92}, ${py - 32})" style="cursor:pointer">
      ${isPicked ? '<rect x="-4" y="-4" width="192" height="72" rx="14" fill="none" stroke="var(--accent)" stroke-width="1.5" stroke-opacity="0.45"/>' : ''}
      <rect width="184" height="64" rx="11" fill="${isPicked ? 'var(--accent-subtle)' : 'var(--surface)'}" stroke="${isPicked ? 'var(--accent)' : (isMe ? 'var(--border-strong)' : 'var(--border)')}" stroke-width="${isPicked ? 1.6 : 1.1}"/>
      <circle cx="14" cy="15.5" r="3.6" fill="${dotCol}"/>
      <text x="23" y="18.5" font-family="var(--font-mono)" font-size="9" font-weight="500" fill="${isPicked || isMe ? 'var(--accent-text)' : 'var(--text-3)'}">${statusText}</text>
      <rect x="152" y="10" width="22" height="22" rx="6" fill="var(--surface-2)"/>
      <g transform="translate(156, 14) scale(0.58)" style="color:${iconCol}">${platformSvgInner(p.platform)}</g>
      <text x="14" y="37.5" font-family="var(--font-sans)" font-size="14" font-weight="600" fill="var(--text-1)">${escSvg(title)}</text>
      <text x="14" y="53" font-family="var(--font-mono)" font-size="10" fill="var(--text-2)">${escSvg(sub)}</text>
    </g>`;
  });

  // Animated Bezier traffic pulses
  let pulseSvg = '';
  for (const pl of pulses) {
    const pos = peerPos.get(pl.pid);
    if (!pos) continue;
    const rawT = Math.min(1, Math.max(0, (nowMs - pl.t0) / pl.dur));
    const t = pl.inbound ? (1 - rawT) : rawT;
    const sx = hubX + 56;
    const sy = hubY;
    const ex = pos.x - 92;
    const ey = pos.y;
    const cx1 = sx + (ex - sx) * 0.48;
    const cx2 = ex - (ex - sx) * 0.48;
    const mt = 1 - t;
    const px = mt * mt * mt * sx + 3 * mt * mt * t * cx1 + 3 * mt * t * t * cx2 + t * t * t * ex;
    const py = mt * mt * mt * sy + 3 * mt * mt * t * sy + 3 * mt * t * t * ey + t * t * t * ey;
    pulseSvg += `<circle cx="${px.toFixed(1)}" cy="${py.toFixed(1)}" r="4.5" fill="${pl.inbound ? 'var(--success)' : 'var(--accent)'}"/>`;
  }

  const pcPicked = target === 'pc';
  const hubNode = `<g data-topo-id="pc" transform="translate(${hubX - 56}, ${hubY - 43})" style="cursor:pointer">
    ${pcPicked ? '<rect x="-4" y="-4" width="120" height="94" rx="15" fill="none" stroke="var(--accent)" stroke-width="1.5" stroke-opacity="0.45"/>' : ''}
    <rect width="112" height="86" rx="12" fill="${pcPicked ? 'var(--accent-subtle)' : 'var(--surface)'}" stroke="${pcPicked ? 'var(--accent)' : 'var(--border-strong)'}" stroke-width="${pcPicked ? 1.6 : 1.3}"/>
    <circle cx="56" cy="27" r="13.5" fill="var(--surface-2)"/>
    <rect x="49" y="22" width="14" height="9" rx="1.8" fill="none" stroke="var(--text-1)" stroke-width="1.5"/>
    <line x1="52" y1="34" x2="60" y2="34" stroke="var(--text-1)" stroke-width="1.5"/>
    <text x="56" y="57" text-anchor="middle" font-family="var(--font-sans)" font-size="13.5" font-weight="600" fill="var(--text-1)">PC Hub</text>
    <text x="56" y="72" text-anchor="middle" font-family="var(--font-mono)" font-size="10" fill="var(--text-3)">${sorted.filter(p => p.transports?.length !== 0).length} online</text>
  </g>`;

  svg.innerHTML = dots + linksSvg + pulseSvg + hubNode + nodesSvg;
}
