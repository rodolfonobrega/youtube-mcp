const invoke = window.__TAURI_INTERNALS__.invoke;
const $ = id => document.getElementById(id);
let data = { videos: [] };
let choices = {};
let current = null;
let visibleIds = [];
let saveTimer = null;
let sentMode = false;
let sentSnapshot = [];
let forwardTimer = null;
let selftestRunning = false;
let activeTab = null;
let transcriptQuery = '';
let claudeOpen = false;
const claudeState = {};

const esc = s => String(s ?? '').replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));

function sessionDateLabel(value) {
  const date = parseDate(value);
  if (!date) return '';
  try {
    return new Intl.DateTimeFormat('pt-BR', { day: '2-digit', month: 'short' })
      .format(date)
      .replace('.', '');
  } catch (_) {
    return `${String(date.getDate()).padStart(2, '0')}/${String(date.getMonth() + 1).padStart(2, '0')}`;
  }
}

function linkify(text) {
  return esc(text).replace(/https?:\/\/[^\s<>"']+/g, url => {
    const clean = url.replace(/[.,;:!?)\]]+$/, '');
    const tail = url.slice(clean.length);
    return `<a href="${clean}" target="_blank" rel="noreferrer">${clean}</a>${tail}`;
  });
}

function parseDate(value) {
  if (typeof value === 'number' && Number.isFinite(value)) {
    return new Date(value < 1e12 ? value * 1000 : value);
  }
  const text = String(value ?? '').trim();
  if (!text) return null;
  if (/^\d+$/.test(text)) {
    const n = Number(text);
    return new Date(n < 1e12 ? n * 1000 : n);
  }
  const date = new Date(text);
  return Number.isNaN(date.getTime()) ? null : date;
}

function parseDuration(value) {
  if (typeof value === 'number' && Number.isFinite(value)) return value;
  const text = String(value ?? '').trim();
  if (!text) return 0;
  if (/^\d+(\.\d+)?$/.test(text)) return parseFloat(text);
  const parts = text.split(':').map(p => parseFloat(p));
  if (parts.some(p => !Number.isFinite(p))) return 0;
  return parts.reduce((acc, p) => acc * 60 + p, 0);
}

function formatDuration(seconds) {
  seconds = Math.max(0, Math.round(seconds));
  const h = Math.floor(seconds / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  const s = seconds % 60;
  return h > 0 ? `${h}h${String(m).padStart(2, '0')}` : `${m}:${String(s).padStart(2, '0')}`;
}

function formatClock(seconds) {
  seconds = Math.max(0, Math.floor(seconds));
  const m = Math.floor(seconds / 60);
  const s = seconds % 60;
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}

function ageCategory(published) {
  const text = String(published ?? '').toLowerCase();
  if (!text) return '';
  if (/hora|hour|\bh\b/.test(text)) return 'day';
  if (/dia|day/.test(text)) return 'day';
  if (/semana|week/.test(text)) return 'week';
  if (/mês|mes\b|month|\bmo\b/.test(text)) return 'month';
  if (/ano|year/.test(text)) return 'year';
  return '';
}

function publishedDateValue(video) {
  const date = String(video?.publishedAt ?? '').slice(0, 10);
  return /^\d{4}-\d{2}-\d{2}$/.test(date) ? date : '';
}

function publishedLabel(video) {
  const date = publishedDateValue(video);
  if (!date) return video.published || '';
  const [year, month, day] = date.split('-');
  return `${day}/${month}/${year}`;
}

function transcriptSegments(video) {
  const t = video.transcript ?? data.transcripts?.[video.id];
  if (!t) return [];
  if (Array.isArray(t)) {
    return t.map(seg => typeof seg === 'string'
      ? { start: null, text: seg }
      : { start: typeof seg.start === 'number' ? seg.start : null, text: String(seg.text ?? '') });
  }
  return String(t).split(/\r?\n+/).map(line => {
    const m = line.match(/^\s*\[?(\d{1,2}:\d{2}(?::\d{2})?)\]?\s*(.*)$/);
    if (m) {
      const parts = m[1].split(':').map(Number);
      const secs = parts.reduce((a, p) => a * 60 + p, 0);
      return { start: secs, text: m[2] };
    }
    return { start: null, text: line };
  }).filter(x => x.text.trim());
}

function transcriptText(video) {
  return transcriptSegments(video).map(s => s.text).join(' ');
}

function estimateTokens(video) {
  const text = transcriptText(video);
  const byText = text.trim() ? Math.ceil(text.trim().length / 4) : 0;
  const byDuration = Math.round(parseDuration(video.duration) * 12);
  return Math.max(byText, byDuration);
}

function scoreOf(id) {
  const value = data.scores?.[id];
  return Number.isFinite(Number(value)) ? Number(value) : null;
}

function percentOf(value) {
  if (value === null) return null;
  return Math.round(Math.max(0, Math.min(1, value)) * 100);
}

function choicesOf(id) {
  if (!choices[id]) choices[id] = { selected: false, discarded: false, priority: false, note: '' };
  return choices[id];
}

function updateChoice(id, patch) {
  choices[id] = { ...choicesOf(id), ...patch };
  scheduleSave();
  render();
  renderHistory();
  if (current?.id === id) updateDetailActions();
}

function scheduleSave() {
  clearTimeout(saveTimer);
  saveTimer = setTimeout(() => {
    invoke('save_progress', { choices }).catch(() => {});
  }, 120);
}

function saveNow() {
  clearTimeout(saveTimer);
  invoke('save_progress', { choices }).catch(() => {});
}

function parseStoryboard(spec) {
  if (!spec || typeof spec !== 'string') return null;
  const parts = spec.split('|');
  const base = parts.shift();
  if (!base) return null;
  for (let level = parts.length - 1; level >= 0; level--) {
    const p = parts[level].split('#');
    if (p.length !== 8) continue;
    const nums = p.slice(0, 5).map(Number);
    const intervalMs = Number(p[5]);
    if (nums.some(n => !Number.isFinite(n) || n <= 0)) continue;
    if (!Number.isFinite(intervalMs) || intervalMs <= 0) continue;
    if (!/^https:\/\/([a-z0-9-]+\.)*ytimg\.com\//i.test(base)) continue;
    const template = base.split('$L').join(String(level)).split('$N').join(p[6]) + '&sigh=' + p[7];
    return {
      width: nums[0], height: nums[1], count: nums[2], cols: nums[3], rows: nums[4],
      intervalMs, template
    };
  }
  return null;
}

function storyboardMoments(video) {
  const board = parseStoryboard(video.storyboard);
  if (!board) return [];
  const duration = parseDuration(video.duration);
  if (!(duration > 0)) return [];
  const capacity = board.cols * board.rows;
  if (!(capacity > 0)) return [];
  const total = Math.min(8, Math.max(1, board.count));
  const frames = [];
  const seen = new Set();
  for (let i = 0; i < total; i++) {
    const seconds = total === 1 ? 0 : Math.max(0, duration - 1) * i / (total - 1);
    const index = Math.min(Math.floor(seconds * 1000 / board.intervalMs), board.count - 1);
    const sheet = Math.floor(index / capacity);
    const cell = index % capacity;
    const key = `${sheet}:${cell}`;
    if (seen.has(key)) continue;
    seen.add(key);
    frames.push({
      seconds,
      sheet,
      cell,
      col: cell % board.cols,
      row: Math.floor(cell / board.cols)
    });
  }
  return frames.map(frame => ({ ...frame, board }));
}

function momentStyle(frame) {
  const displayWidth = 104;
  const scale = displayWidth / frame.board.width;
  const displayHeight = Math.max(1, Math.round(frame.board.height * scale));
  const sheetWidth = frame.board.cols * frame.board.width * scale;
  const sheetHeight = frame.board.rows * frame.board.height * scale;
  const url = frame.board.template.split('$M').join(String(frame.sheet));
  return `width:${displayWidth}px;height:${displayHeight}px;background-image:url('${url}');background-size:${sheetWidth}px ${sheetHeight}px;background-position:-${frame.col * frame.board.width * scale}px -${frame.row * frame.board.height * scale}px`;
}

function matchesFilters(v) {
  const filter = $('filter').value.trim().toLowerCase();
  if (filter && !`${v.title} ${v.channel}`.toLowerCase().includes(filter)) return false;
  const c = choices[v.id];
  if ($('selectedOnly').checked && !c?.selected) return false;
  const lang = $('langFilter').value;
  if (lang && (v.language || '') !== lang) return false;
  const origin = $('originFilter').value;
  if (origin && (v.origin || 'youtube') !== origin) return false;
  if ($('transcriptOnly').checked && !transcriptSegments(v).length) return false;
  const secs = parseDuration(v.duration);
  const duration = $('durationFilter').value;
  if (duration === 'short' && !(secs > 0 && secs < 240)) return false;
  if (duration === 'medium' && !(secs >= 240 && secs <= 1200)) return false;
  if (duration === 'long' && !(secs > 1200)) return false;
  const pub = $('publishedFilter').value;
  if (pub) {
    const order = { day: 1, week: 2, month: 3, year: 4 };
    const cat = ageCategory(v.published);
    if (!cat || order[cat] > order[pub]) return false;
  }
  const from = $('publishedFrom').value;
  const to = $('publishedTo').value;
  if (from || to) {
    const date = publishedDateValue(v);
    if (!date) return false;
    if (from && date < from) return false;
    if (to && date > to) return false;
  }
  return true;
}

function populateLanguageFilter() {
  const select = $('langFilter');
  const currentValue = select.value;
  const languages = [...new Set(data.videos.map(v => v.language).filter(Boolean))].sort();
  select.innerHTML = '<option value="">Idioma</option>' +
    languages.map(l => `<option value="${esc(l)}">${esc(l.toUpperCase())}</option>`).join('');
  select.value = languages.includes(currentValue) ? currentValue : '';
}

function renderHistory() {
  const box = $('history');
  const history = data.history || [];
  if (!history.length) {
    box.innerHTML = '<p class="subtitle">Sem sessões anteriores.</p>';
    return;
  }
  const startOfToday = new Date();
  startOfToday.setHours(0, 0, 0, 0);
  const today = [], previous = [];
  for (const item of history) {
    const created = parseDate(item.created_at ?? item.createdAt);
    (created && created >= startOfToday ? today : previous).push(item);
  }
  const selectedNow = Object.values(choices).filter(c => c.selected && !c.discarded).length;
  const itemHtml = item => {
    const isCurrent = item.id === (data.session || data.id);
    const date = sessionDateLabel(item.created_at ?? item.createdAt);
    const meta = [
      date,
      `${item.count ?? 0} vídeos`,
      isCurrent ? `${selectedNow} ${selectedNow === 1 ? 'escolhido' : 'escolhidos'}` : ''
    ].filter(Boolean).join(' · ');
    return `<button class="history-item ${isCurrent ? 'current' : ''}" data-history="${esc(item.id)}" title="${esc(item.query)}">
      <span class="history-title">${esc(item.query || item.id)}</span>
      <span class="history-meta">${esc(meta)}</span>
    </button>`;
  };
  box.innerHTML =
    (today.length ? `<div class="history-group">Hoje</div>${today.map(itemHtml).join('')}` : '') +
    (previous.length ? `<div class="history-group">Anteriores</div>${previous.slice(0, 25).map(itemHtml).join('')}` : '');
}

function renderTopBar() {
  const videos = data.videos || [];
  const queries = Array.isArray(data.queries) ? data.queries.filter(Boolean) : [];
  const query = data.query || queries[0] || 'sua pesquisa';
  const consultas = queries.length || 1;
  const recomendados = videos.filter(v => {
    const score = scoreOf(v.id);
    return score !== null && score >= 0.05;
  }).length;
  $('topSummary').textContent = `Claude buscou ${videos.length} vídeos no YouTube para '${query}' em ${consultas} consultas e ${recomendados} recomendados.`;
  $('topSummary').title = data.message || $('topSummary').textContent;
  const languages = new Set(videos.map(v => v.language).filter(Boolean));
  $('topCounts').textContent = `${videos.length} candidatos · ${languages.size} ${languages.size === 1 ? 'idioma' : 'idiomas'}`;
  $('pathToggle').textContent = $('pathBox').hidden ? 'Ver caminho' : 'Ocultar caminho';
  $('topChips').innerHTML = queries.slice(0, 8).map(q => `<span class="chip" title="${esc(q)}">${esc(q)}</span>`).join('');
  const origins = [...new Set(videos.map(v => v.origin || 'youtube'))];
  $('pathBox').innerHTML =
    `<strong>Consulta principal:</strong> ${esc(query)}` +
    `<ol>${(queries.length ? queries : [query]).map(q => `<li>${esc(q)}</li>`).join('')}</ol>` +
    `<div>Origens: ${origins.map(o => `<span class="chip">${esc(o)}</span>`).join(' ')} · ${videos.length} vídeo(s)</div>`;
  $('message').textContent = data.message || '';

  const warnings = [];
  const pushWarning = item => {
    if (!item) return;
    if (typeof item === 'string') warnings.push(item);
    else warnings.push(item.text || item.message || item.reason || JSON.stringify(item));
  };
  if (Array.isArray(data.warnings)) data.warnings.forEach(pushWarning);
  pushWarning(data.warning);
  if (data.blocked) pushWarning('O YouTube bloqueou temporariamente a busca.');
  const band = $('warningBand');
  if (warnings.length) {
    $('warningText').textContent = warnings.join(' ');
    band.hidden = false;
  } else {
    $('warningText').textContent = '';
    band.hidden = true;
  }
}

function render() {
  if (sentMode) return;
  const videos = data.videos.filter(matchesFilters);
  visibleIds = videos.map(v => v.id);
  $('videos').innerHTML = videos.map((v, index) => {
    const c = choicesOf(v.id);
    const score = scoreOf(v.id);
    const pct = percentOf(score);
    const reason = data.score_reasons?.[v.id] || (score !== null && score < 0.05 ? 'pouca relação' : (score === null ? 'sem nota do modelo' : 'relevância estimada'));
    const thumb = v.thumbnail || `https://i.ytimg.com/vi/${encodeURIComponent(v.id)}/hqdefault.jpg`;
    const channelLine = [v.channel, v.views].filter(Boolean).map(esc).join(' · ');
    const meta = [publishedLabel(v), v.language ? String(v.language).toUpperCase() : '', v.origin]
      .filter(Boolean).map(x => `<span class="chip">${esc(x)}</span>`).join('');
    const scoreHtml = pct === null
      ? `<div class="score-row"><span>—</span><div class="score-bar"></div></div><div class="score-reason">sem nota do modelo</div>`
      : `<div class="score-row"><span title="Nota ${pct}/100">${pct}</span><div class="score-bar"><div class="score-fill ${pct < 25 ? 'low' : ''}" style="width:${pct}%"></div></div></div><div class="score-reason" title="${esc(reason)}">${esc(reason)}</div>`;
    return `<article class="card ${c.selected ? 'selected' : ''} ${c.discarded ? 'discarded' : ''} ${current?.id === v.id ? 'open' : ''}" data-open="${esc(v.id)}" data-index="${index}" title="${esc(v.title)}">
      <div class="thumb-wrap">
        <img src="${esc(thumb)}" alt="" loading="lazy">
        <input type="checkbox" class="thumb-check" data-check="${esc(v.id)}" ${c.selected ? 'checked' : ''} title="Marcar para usar (${index + 1})">
        ${c.priority ? '<span class="priority-badge" title="Prioridade">★</span>' : ''}
        <span class="duration-badge">${esc(formatDuration(parseDuration(v.duration)))}</span>
      </div>
      <div class="card-content">
        <h3>${esc(v.title)}</h3>
        <div class="card-channel">${channelLine}</div>
        <div class="meta-line">${meta}</div>
        ${scoreHtml}
      </div>
    </article>`;
  }).join('') || '<p class="subtitle" style="grid-column:1/-1">Nenhum vídeo corresponde aos filtros.</p>';

  const selected = Object.entries(choices).filter(([, v]) => v.selected && !v.discarded);
  const selectedVideos = selected.map(([id]) => data.videos.find(v => v.id === id)).filter(Boolean);
  const totalSeconds = selectedVideos.reduce((acc, v) => acc + parseDuration(v.duration), 0);
  const totalTokens = selectedVideos.reduce((acc, v) => acc + estimateTokens(v), 0);
  const chosenWord = selected.length === 1 ? 'escolhido' : 'escolhidos';
  $('summary').textContent = selected.length
    ? `${selected.length} ${chosenWord} · ~${formatDuration(totalSeconds)} de vídeo · ~${(totalTokens / 1000).toFixed(0)} mil tokens de transcrição`
    : 'Nenhum vídeo escolhido';
  $('send').textContent = `Enviar ${selected.length} ${selected.length === 1 ? 'vídeo' : 'vídeos'}`;
  $('count').textContent = `${videos.length} vídeos · ordenados pelo modelo`;
  $('count').title = `${videos.length} vídeos · ordenados pelo modelo${data.query ? ` · consulta: ${data.query}` : ''}`;
}

function setDetailVisible(visible) {
  const main = $('pickerMain');
  main.classList.toggle('has-detail', visible);
  main.classList.toggle('no-detail', !visible);
  $('details').hidden = !visible;
}

function updateDetailActions() {
  if (!current) return;
  const box = $('details');
  const c = choicesOf(current.id);
  const select = box.querySelector('[data-select]');
  if (select) {
    select.classList.toggle('active', c.selected);
    select.textContent = c.selected ? '✓ Usar' : 'Usar';
  }
  const discard = box.querySelector('[data-discard]');
  if (discard) discard.classList.toggle('active', c.discarded);
  const priority = box.querySelector('[data-priority]');
  if (priority) priority.classList.toggle('active', c.priority);
}

function renderTabContent(video) {
  const container = $('tabContent');
  if (!container || !video) return;
  const segments = transcriptSegments(video);
  const chapters = Array.isArray(video.chapters) ? video.chapters : [];
  const comments = Array.isArray(video.comments) ? video.comments : [];
  if (activeTab === 'transcript') {
    if (!segments.length) {
      container.innerHTML = '<p class="subtitle">Sem transcrição em cache para este vídeo.</p>';
      return;
    }
    container.innerHTML = `<input id="transcriptSearch" class="transcript-search" placeholder="Buscar na transcrição" value="${esc(transcriptQuery)}">
      <div class="transcript-list" id="transcriptList">
        ${segments.map(seg => `<button class="transcript-line" data-seek="${seg.start ?? ''}" data-text="${esc(seg.text.toLowerCase())}">${seg.start !== null ? `<span class="transcript-time">${formatClock(seg.start)}</span>` : ''}${esc(seg.text)}</button>`).join('')}
      </div>`;
    const search = $('transcriptSearch');
    const applyFilter = () => {
      const term = transcriptQuery.trim().toLowerCase();
      container.querySelectorAll('.transcript-line').forEach(line => {
        line.style.display = !term || line.dataset.text.includes(term) ? 'block' : 'none';
      });
    };
    if (search) search.oninput = () => { transcriptQuery = search.value; applyFilter(); };
    applyFilter();
  } else if (activeTab === 'chapters') {
    container.innerHTML = chapters.length
      ? chapters.map(ch => {
          const start = parseDuration(ch.start ?? ch.time ?? 0);
          return `<button class="chapter-line" data-seek="${start}">${esc(ch.title ?? ch.label ?? 'Capítulo')} · ${esc(formatClock(start))}</button>`;
        }).join('')
      : '<p class="subtitle">Sem capítulos disponíveis.</p>';
  } else if (activeTab === 'comments') {
    container.innerHTML = comments.length
      ? comments.map(cm => `<p><strong>${esc(cm.author || 'Anônimo')}</strong> · ${esc(cm.likes || '')}<br>${esc(cm.text || '')}</p>`).join('')
      : '<p class="subtitle">Sem comentários em cache para este vídeo.</p>';
  } else {
    container.innerHTML = video.description
      ? `<p>${linkify(video.description)}</p>`
      : '<p class="subtitle">Sem descrição disponível.</p>';
  }
}

function showTab(name) {
  activeTab = name;
  const box = $('details');
  box.querySelectorAll('.tab-btn').forEach(btn => btn.classList.toggle('active', btn.dataset.tab === name));
  renderTabContent(current);
}

function renderDetails() {
  const video = current;
  const box = $('details');
  if (!video) {
    box.innerHTML = '';
    return;
  }
  const c = choicesOf(video.id);
  const initial = parseDuration(video.duration);
  const chapters = Array.isArray(video.chapters) ? video.chapters : [];
  const segments = transcriptSegments(video);
  const comments = Array.isArray(video.comments) ? video.comments : [];
  if (!activeTab) {
    activeTab = segments.length ? 'transcript' : (chapters.length ? 'chapters' : (comments.length ? 'comments' : 'description'));
  }
  const tabs = [
    ['transcript', 'Transcrição'],
    ['chapters', `Capítulos${chapters.length ? ` ${chapters.length}` : ''}`],
    ['comments', `Comentários${comments.length ? ` ${comments.length}` : ''}`],
    ['description', 'Descrição']
  ];
  const tabsHtml = tabs.map(([key, label]) => `<button class="tab-btn ${activeTab === key ? 'active' : ''}" data-tab="${key}" role="tab">${esc(label)}</button>`).join('');
  const moments = storyboardMoments(video);
  const momentsHtml = moments.length
    ? `<div class="details-section-title">Momentos (${moments.length})</div><div class="moments">${moments.map(frame => {
        if (data.selftest) {
          return `<button class="moment selftest-placeholder" data-seek="${frame.seconds}" title="Momento em ${formatClock(frame.seconds)}">Momento<span class="moment-time">${formatClock(frame.seconds)}</span></button>`;
        }
        return `<button class="moment" data-seek="${frame.seconds}" title="Momento em ${formatClock(frame.seconds)}" style="${esc(momentStyle(frame))}"><span class="moment-time">${formatClock(frame.seconds)}</span></button>`;
      }).join('')}</div>`
    : '';
  const playerSrc = data.selftest
    ? 'about:blank'
    : `https://www.youtube-nocookie.com/embed/${encodeURIComponent(video.id)}?autoplay=0`;
  const cs = claudeState[video.id] || { prompt: '', answer: '', error: false };
  claudeState[video.id] = cs;
  const meta = [video.channel, video.views, formatDuration(initial), publishedLabel(video), video.language ? String(video.language).toUpperCase() : '']
    .filter(Boolean).map(esc).join(' · ');
  const provenance = [video.origin, video.query ? `“${video.query}”` : ''].filter(Boolean).map(esc).join(' · ');
  const url = video.url || `https://www.youtube.com/watch?v=${video.id}`;
  box.innerHTML = `
    <div class="detail-head">
      <div class="detail-head-text">
        <h2 class="detail-title">${esc(video.title)}</h2>
        <p class="detail-meta">${meta}</p>
        ${provenance ? `<p class="detail-provenance">${provenance}</p>` : ''}
      </div>
      <button class="detail-close" data-close-detail title="Fechar detalhes">✕</button>
    </div>
    <div class="detail-top-actions">
      <button id="claudeToggle" title="Perguntar ao Claude sobre este vídeo">💬 Perguntar ao Claude</button>
      <a href="${esc(url)}" target="_blank" rel="noreferrer">Abrir no YouTube ↗</a>
    </div>
    <div id="claudeBox" class="claude-box" ${claudeOpen ? '' : 'hidden'}>
      <textarea id="claudePrompt" rows="2" placeholder="Ex.: este vídeo responde à minha pergunta?">${esc(cs.prompt || '')}</textarea>
      <button id="askClaude">Perguntar ao Claude</button>
      <div id="claudeAnswer" class="claude-answer ${cs.error ? 'error' : ''}" ${cs.answer ? '' : 'hidden'}>${esc(cs.answer || '')}</div>
    </div>
    <iframe id="player" src="${playerSrc}" allow="autoplay; encrypted-media; picture-in-picture" allowfullscreen></iframe>
    ${momentsHtml}
    <div class="detail-actions">
      <button data-select="${esc(video.id)}" class="${c.selected ? 'active' : ''}">${c.selected ? '✓ Usar' : 'Usar'}</button>
      <button data-discard="${esc(video.id)}" class="discard ${c.discarded ? 'active' : ''}">✗ Descartar</button>
      <button data-priority="${esc(video.id)}" class="${c.priority ? 'active' : ''}">★ Prioridade</button>
    </div>
    <div class="notes">
      <label for="note">Nota para o Claude</label>
      <textarea id="note" rows="2" placeholder="Nota para o Claude (ex.: 'use só 1:00–2:00')">${esc(c.note || '')}</textarea>
    </div>
    <div class="tabs" role="tablist">${tabsHtml}</div>
    <div id="tabContent" class="tab-content"></div>
  `;
  box.scrollTop = 0;
  renderTabContent(video);
  const note = $('note');
  if (note) {
    note.oninput = () => {
      choices[video.id] = { ...choicesOf(video.id), note: note.value };
      scheduleSave();
    };
  }
  const toggle = $('claudeToggle');
  if (toggle) {
    toggle.onclick = () => {
      claudeOpen = !claudeOpen;
      $('claudeBox').hidden = !claudeOpen;
      if (claudeOpen) $('claudePrompt')?.focus();
    };
  }
  const ask = $('askClaude');
  if (ask) ask.onclick = () => askClaude(video);
  const promptBox = $('claudePrompt');
  if (promptBox) promptBox.oninput = () => { cs.prompt = promptBox.value; };
}

function openDetail(id) {
  const found = data.videos.find(v => v.id === id) || null;
  if (!found) return;
  current = found;
  activeTab = null;
  transcriptQuery = '';
  claudeOpen = false;
  setDetailVisible(true);
  document.querySelectorAll('.card').forEach(card => card.classList.toggle('open', card.dataset.open === id));
  renderDetails();
}

function closeDetail() {
  current = null;
  setDetailVisible(false);
  $('details').innerHTML = '';
  document.querySelectorAll('.card.open').forEach(card => card.classList.remove('open'));
}

async function askClaude(video) {
  const promptBox = $('claudePrompt');
  const answerBox = $('claudeAnswer');
  const button = $('askClaude');
  if (!promptBox || !answerBox || !button) return;
  const cs = claudeState[video.id] || (claudeState[video.id] = { prompt: '', answer: '', error: false });
  cs.prompt = promptBox.value;
  const question = promptBox.value.trim();
  if (!question) {
    answerBox.hidden = false;
    answerBox.className = 'claude-answer error';
    answerBox.textContent = 'Digite uma pergunta primeiro.';
    cs.answer = answerBox.textContent;
    cs.error = true;
    return;
  }
  const transcript = transcriptSegments(video).slice(0, 200)
    .map(s => `${s.start !== null ? `[${formatClock(s.start)}] ` : ''}${s.text}`).join('\n')
    .slice(0, 12000);
  const prompt = [
    'Você está ajudando a escolher vídeos do YouTube para uma pesquisa.',
    `Título: ${video.title}`,
    `Canal: ${video.channel || ''}`,
    `Duração: ${formatDuration(parseDuration(video.duration))}`,
    `Descrição: ${(video.description || '').slice(0, 3000)}`,
    transcript ? `Transcrição (trecho):\n${transcript}` : '',
    `Pergunta: ${question}`,
    'Responda em português do Brasil, de forma curta e objetiva.'
  ].filter(Boolean).join('\n');
  button.disabled = true;
  answerBox.hidden = false;
  answerBox.className = 'claude-answer';
  answerBox.textContent = 'Perguntando ao Claude…';
  cs.answer = '';
  cs.error = false;
  try {
    const answer = await invoke('ask_claude', { prompt });
    answerBox.className = 'claude-answer';
    answerBox.textContent = answer;
    cs.answer = answer;
    cs.error = false;
  } catch (error) {
    const message = `Aviso: não foi possível perguntar ao Claude. ${String(error)}`;
    answerBox.className = 'claude-answer error';
    answerBox.textContent = message;
    cs.answer = message;
    cs.error = true;
  } finally {
    button.disabled = false;
  }
}

function seekTo(seconds) {
  if (!current || data.selftest) return;
  const iframe = $('player');
  if (iframe) iframe.src = `https://www.youtube-nocookie.com/embed/${encodeURIComponent(current.id)}?start=${Math.floor(seconds)}&autoplay=1`;
}

function sortedSelected() {
  const selected = Object.entries(choices)
    .filter(([, v]) => v.selected && !v.discarded)
    .map(([id, v]) => ({ id, priority: !!v.priority, note: v.note || '' }));
  const order = new Map(data.videos.map((v, i) => [v.id, i]));
  selected.sort((a, b) => {
    const dp = Number(b.priority) - Number(a.priority);
    if (dp) return dp;
    const ds = (scoreOf(b.id) ?? -1) - (scoreOf(a.id) ?? -1);
    if (ds) return ds;
    return (order.get(a.id) ?? 0) - (order.get(b.id) ?? 0);
  });
  return selected;
}

function showConfirm() {
  if (sentMode) return;
  const selected = sortedSelected();
  const videos = selected.map(s => data.videos.find(v => v.id === s.id)).filter(Boolean);
  const totalSeconds = videos.reduce((acc, v) => acc + parseDuration(v.duration), 0);
  const totalTokens = videos.reduce((acc, v) => acc + estimateTokens(v), 0);
  $('confirmTitle').textContent = selected.length ? `Enviar ${selected.length} ${selected.length === 1 ? 'vídeo' : 'vídeos'}?` : 'Enviar seleção vazia?';
  $('confirmText').textContent = selected.length
    ? `Serão enviados ${selected.length} ${selected.length === 1 ? 'vídeo' : 'vídeos'} (~${formatDuration(totalSeconds)} de vídeo, ~${(totalTokens / 1000).toFixed(0)} mil tokens). A prioridade e as observações também serão enviadas.`
    : 'Nenhum vídeo foi marcado. O agente receberá uma seleção vazia.';
  $('confirmModal').hidden = false;
  $('confirmSend').focus();
}

function hideConfirm() {
  $('confirmModal').hidden = true;
}

async function finish(status, extra = {}) {
  if (status === 'sent') {
    if (sentMode) return;
    const selected = sortedSelected();
    const discarded = Object.entries(choices).filter(([, v]) => v.discarded).map(([id]) => id);
    try {
      await invoke('respond', { response: { status: 'sent', videos: selected, discarded } });
    } catch (e) {
      alert('Não foi possível salvar a resposta: ' + e);
      return;
    }
    sentSnapshot = selected;
    sentMode = true;
    closeSentScreen(false);
    document.body.classList.add('sent-mode');
    $('pickerMain').hidden = true;
    $('footer').hidden = true;
    $('sentScreen').hidden = false;
    renderSent();
    return;
  }
  saveNow();
  const selected = sortedSelected();
  const discarded = Object.entries(choices).filter(([, v]) => v.discarded).map(([id]) => id);
  try {
    await invoke('respond', { response: { status, videos: selected, discarded, ...extra } });
  } catch (e) {
    alert('Não foi possível salvar a resposta: ' + e);
  }
}

function renderSent() {
  const selectedIds = new Set(sentSnapshot.map(item => item.id));
  const selectedVideos = sentSnapshot.map(item => ({ item, video: data.videos.find(v => v.id === item.id) })).filter(x => x.video);
  const totalSeconds = selectedVideos.reduce((acc, x) => acc + parseDuration(x.video.duration), 0);
  const totalTokens = selectedVideos.reduce((acc, x) => acc + estimateTokens(x.video), 0);
  const prioritarios = sentSnapshot.filter(item => item.priority).length;
  $('sentSummary').textContent = `${sentSnapshot.length} ${sentSnapshot.length === 1 ? 'vídeo enviado' : 'vídeos enviados'}${prioritarios ? ` · ${prioritarios} com prioridade` : ''} · ~${formatDuration(totalSeconds)} de vídeo · ~${(totalTokens / 1000).toFixed(0)} mil tokens de transcrição`;
  const notChosen = data.videos.filter(v => !selectedIds.has(v.id));
  $('notChosenSummary').textContent = `Não escolhidos (${notChosen.length})`;
  $('notChosenList').innerHTML = notChosen.length
    ? notChosen.map(v => {
        const score = scoreOf(v.id);
        const pct = percentOf(score);
        const status = choicesOf(v.id).discarded ? 'descartado' : 'não marcado';
        return `<div class="not-chosen-item"><span class="chip">${esc(status)}</span><strong>${esc(v.title)}</strong><span>${esc(v.channel || '')}${pct !== null ? ` · ${pct}/100` : ' · sem nota'}</span></div>`;
      }).join('')
    : '<p class="subtitle">Todos os vídeos foram escolhidos.</p>';
  $('notChosenDetails').open = false;
}

function closeSentScreen(showPicker) {
  $('sentScreen').hidden = true;
  document.body.classList.remove('sent-mode');
  $('pickerMain').hidden = false;
  $('footer').hidden = false;
  if (showPicker) {
    sentMode = false;
    render();
    if (current) renderDetails();
  }
}

async function applyRequest(request) {
  data = request || { videos: [] };
  data.videos = Array.isArray(data.videos) ? data.videos : [];
  data.scores = data.scores || {};
  data.score_reasons = data.score_reasons || data.scoreReasons || {};
  data.transcripts = data.transcripts || {};
  data.history = Array.isArray(data.history) ? data.history : [];
  data.queries = Array.isArray(data.queries) ? data.queries : [];
  choices = {};
  current = null;
  sentMode = false;
  sentSnapshot = [];
  activeTab = null;
  transcriptQuery = '';
  claudeOpen = false;
  for (const key of Object.keys(claudeState)) delete claudeState[key];
  closeSentScreen(false);
  hideConfirm();
  setDetailVisible(false);
  await loadProgressChoices();
  populateLanguageFilter();
  renderHistory();
  renderTopBar();
  render();
  renderDetails();
}

async function loadProgressChoices() {
  try {
    const saved = await invoke('progress');
    if (saved && typeof saved === 'object') choices = saved;
  } catch (_) {}
}

async function captureStep(name) {
  await sleep(260);
  try {
    await invoke('selftest_capture', { name });
  } catch (error) {
    console.error('Falha ao capturar passo', name, error);
  }
}

async function runSelftest() {
  if (selftestRunning) return;
  selftestRunning = true;
  try {
    await sleep(500);
    await captureStep('grade');
    $('layout').click();
    await captureStep('lista');
    $('layout').click();
    if (data.videos[0]) {
      openDetail(data.videos[0].id);
      await sleep(250);
      await captureStep('detalhe');
    }
    if (data.videos[0]) updateChoice(data.videos[0].id, { selected: true, priority: true, note: 'Começar por este vídeo' });
    if (data.videos[1]) updateChoice(data.videos[1].id, { selected: true });
    if (data.videos[0]) openDetail(data.videos[0].id);
    await captureStep('marcado');
    showConfirm();
    await captureStep('enviar');
    hideConfirm();
    await finish('sent');
    await captureStep('enviado');
    if ($('notChosenDetails')) $('notChosenDetails').open = true;
    await captureStep('nao-escolhidos');
  } catch (error) {
    console.error('Autoteste falhou', error);
  } finally {
    invoke('selftest_done').catch(() => {});
  }
}

function startForwardPolling() {
  if (forwardTimer) clearInterval(forwardTimer);
  forwardTimer = setInterval(async () => {
    try {
      const forward = await invoke('take_forward');
      if (forward) await applyRequest(forward);
    } catch (_) {}
  }, 900);
}

document.addEventListener('click', e => {
  const target = e.target;
  const link = target.closest?.('a[href]');
  if (link) {
    const href = link.getAttribute('href') || '';
    if (/^https?:\/\//i.test(href)) {
      e.preventDefault();
      invoke('open_external', { url: href }).catch(() => {});
      return;
    }
  }
  if (target.matches('[data-check]')) {
    const id = target.dataset.check;
    updateChoice(id, { selected: target.checked, discarded: target.checked ? false : choicesOf(id).discarded });
    return;
  }
  const action = target.closest('[data-select], [data-priority], [data-discard], [data-seek], [data-open], [data-tab], [data-close-detail]');
  if (action) {
    if (action.dataset.closeDetail !== undefined) {
      closeDetail();
      return;
    }
    if (action.dataset.tab) {
      showTab(action.dataset.tab);
      return;
    }
    if (action.dataset.select) {
      const id = action.dataset.select;
      updateChoice(id, { selected: !choicesOf(id).selected, discarded: false });
      return;
    }
    if (action.dataset.priority) {
      const id = action.dataset.priority;
      updateChoice(id, { priority: !choicesOf(id).priority });
      return;
    }
    if (action.dataset.discard) {
      const id = action.dataset.discard;
      const c = choicesOf(id);
      updateChoice(id, { discarded: !c.discarded, selected: c.discarded ? c.selected : false });
      return;
    }
    if (action.dataset.seek !== undefined && action.dataset.seek !== '') {
      seekTo(Number(action.dataset.seek));
      return;
    }
    if (action.dataset.open) {
      openDetail(action.dataset.open);
      return;
    }
  }
});

$('filter').oninput = render;
$('selectedOnly').onchange = render;
$('langFilter').onchange = render;
$('durationFilter').onchange = render;
$('originFilter').onchange = render;
$('publishedFilter').onchange = render;
$('publishedFrom').onchange = render;
$('publishedTo').onchange = render;
$('transcriptOnly').onchange = render;
$('layout').onclick = () => {
  const list = $('videos').classList.toggle('list');
  $('layout').textContent = list ? '▦' : '☰';
};
$('theme').onclick = () => document.body.classList.toggle('light');
$('pathToggle').onclick = () => {
  const box = $('pathBox');
  box.hidden = !box.hidden;
  $('pathToggle').textContent = box.hidden ? 'Ver caminho' : 'Ocultar caminho';
};
$('send').onclick = showConfirm;
$('confirmCancel').onclick = hideConfirm;
$('confirmSend').onclick = async () => {
  hideConfirm();
  await finish('sent');
};
$('more').onclick = () => finish('more');
$('braveSearch').onclick = () => finish('more', { action: 'brave' });
$('retrySearch').onclick = () => finish('more', { action: 'retry' });
$('reopen').onclick = () => closeSentScreen(true);

window.addEventListener('keydown', e => {
  if (e.key === 'Escape') {
    if (!$('confirmModal').hidden) {
      hideConfirm();
      return;
    }
    if (sentMode) return;
    if (current) {
      closeDetail();
      return;
    }
    finish('dismissed');
    return;
  }
  if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') {
    e.preventDefault();
    if (sentMode) return;
    if (!$('confirmModal').hidden) {
      hideConfirm();
      finish('sent');
    } else {
      showConfirm();
    }
    return;
  }
  const tag = e.target?.tagName?.toLowerCase();
  if (tag === 'input' || tag === 'textarea' || tag === 'select') return;
  if (sentMode) return;
  if (e.key === '/') {
    e.preventDefault();
    $('filter').focus();
    return;
  }
  if (/^[1-9]$/.test(e.key)) {
    const id = visibleIds[Number(e.key) - 1];
    if (id) openDetail(id);
    return;
  }
  if (!current) return;
  if (e.key.toLowerCase() === 'y' || e.key.toLowerCase() === 'u') {
    updateChoice(current.id, { selected: !choicesOf(current.id).selected, discarded: false });
  } else if (e.key.toLowerCase() === 'n' || e.key.toLowerCase() === 'd') {
    const c = choicesOf(current.id);
    updateChoice(current.id, { discarded: !c.discarded, selected: c.discarded ? c.selected : false });
  } else if (e.key.toLowerCase() === 's' || e.key.toLowerCase() === 'p') {
    updateChoice(current.id, { priority: !choicesOf(current.id).priority });
  } else if (e.key === 'Enter') {
    openDetail(current.id);
  }
});

(async () => {
  try {
    const request = await invoke('request');
    await applyRequest(request);
  } catch (error) {
    console.error('Falha ao carregar pedido', error);
  }
  if (data.selftest) {
    runSelftest();
  } else {
    startForwardPolling();
  }
})();
