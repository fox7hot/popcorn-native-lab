'use strict';

(function () {
  var TMDB_BASES = ['https://api.tmdb.org/3', 'https://api.themoviedb.org/3'];
  var TMDB_IMG = 'https://image.tmdb.org/t/p';
  var CINEMETA_BASE = 'https://v3-cinemeta.strem.io';
  var YTS_BASES = ['https://movies-api.accel.li', 'https://yts.pw'];
  var EZTV_BASES = ['https://eztv.li', 'https://eztvx.to'];
  var DEFAULT_TRACKERS = [
    'udp://tracker.opentrackr.org:1337/announce',
    'udp://open.stealth.si:80/announce',
    'udp://tracker.torrent.eu.org:451/announce',
    'udp://exodus.desync.com:6969/announce',
    'udp://tracker.openbittorrent.com:6969/announce',
    'udp://explodie.org:6969/announce',
    'udp://tracker.tiny-vps.com:6969/announce',
    'wss://tracker.openwebtorrent.com'
  ];

  var state = {
    tab: 'movies',
    sort: 'trending',
    query: '',
    page: 1,
    hasMore: false,
    items: [],
    players: [],
    settings: {
      tmdbKey: '',
      torrentioBase: 'https://torrentio.strem.fun/',
      defaultPlayer: 'internal',
      customPlayerPath: '',
      downloadDir: ''
    },
    userData: {
      bookmarks: [],
      watched: []
    },
    detail: null,
    detailStreams: [],
    streamsSort: 'recommended',
    torrentResults: [],
    torrentSort: 'seeds',
    selectedEpisode: null,
    streamPoll: null,
    activeStreamUrl: '',
    activeMagnet: '',
    activeTitle: '',
    previewStream: null,
    previewTitle: ''
  };

  var ytsShotsCache = {};
  var EYE_SVG = '<svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z"/><circle cx="12" cy="12" r="3"/></svg>';

  var extIdCache = new Map();

  function $(id) { return document.getElementById(id); }

  function esc(str) {
    return String(str || '').replace(/[&<>"']/g, function (ch) {
      return { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[ch];
    });
  }

  function formatBytes(bytes) {
    var b = Number(bytes) || 0;
    if (b <= 0) return '';
    if (b >= 1073741824) return (b / 1073741824).toFixed(2) + ' GB';
    if (b >= 1048576) return (b / 1048576).toFixed(1) + ' MB';
    return Math.round(b / 1024) + ' KB';
  }

  function parseUnixDate(val) {
    if (val === undefined || val === null || val === '') return 0;
    if (typeof val === 'number') {
      if (!isFinite(val) || val <= 0) return 0;
      return val > 1e12 ? Math.floor(val / 1000) : Math.floor(val);
    }
    var s = String(val).trim();
    if (/^\d+$/.test(s)) {
      var n = parseInt(s, 10);
      return n > 1e12 ? Math.floor(n / 1000) : (n > 0 ? n : 0);
    }
    var ms = Date.parse(s.replace(' ', 'T') + (/Z|[+-]\d\d:?\d\d$/.test(s) ? '' : ''));
    if (isNaN(ms)) ms = Date.parse(s);
    return (!isNaN(ms) && ms > 0) ? Math.floor(ms / 1000) : 0;
  }

  function formatUploaded(unixSec) {
    var ts = Number(unixSec) || 0;
    if (ts <= 0) return '—';
    var diff = Math.floor(Date.now() / 1000) - ts;
    if (diff < 0) diff = 0;
    if (diff < 3600) return Math.max(1, Math.floor(diff / 60)) + 'm ago';
    if (diff < 172800) return Math.floor(diff / 3600) + 'h ago';
    if (diff < 2592000) return Math.floor(diff / 86400) + 'd ago';
    if (diff < 31536000) return Math.floor(diff / 2592000) + 'mo ago';
    var d = new Date(ts * 1000);
    return d.getUTCFullYear() + '-' + String(d.getUTCMonth() + 1).padStart(2, '0') + '-' + String(d.getUTCDate()).padStart(2, '0');
  }

  function fullDateTitle(unixSec) {
    var ts = Number(unixSec) || 0;
    if (ts <= 0) return 'Upload date not provided by source';
    return 'Uploaded ' + new Date(ts * 1000).toLocaleString();
  }

  function sortStreamsList(list, mode) {
    var copy = (list || []).slice();
    if (mode === 'newest') {
      copy.sort(function (a, b) {
        var ta = Number(a.uploadedAt) || 0;
        var tb = Number(b.uploadedAt) || 0;
        if (ta > 0 && tb <= 0) return -1;
        if (tb > 0 && ta <= 0) return 1;
        return (tb - ta) || ((b.seeds || 0) - (a.seeds || 0));
      });
    } else if (mode === 'oldest') {
      copy.sort(function (a, b) {
        var ta = Number(a.uploadedAt) || 0;
        var tb = Number(b.uploadedAt) || 0;
        if (ta > 0 && tb <= 0) return -1;
        if (tb > 0 && ta <= 0) return 1;
        return (ta - tb) || ((b.seeds || 0) - (a.seeds || 0));
      });
    } else if (mode === 'seeds') {
      copy.sort(function (a, b) {
        return ((b.seeds || 0) - (a.seeds || 0)) || ((b.uploadedAt || 0) - (a.uploadedAt || 0));
      });
    } else {
      copy.sort(function (a, b) {
        return ((b.score !== undefined ? b.score : (b.seeds || 0)) - (a.score !== undefined ? a.score : (a.seeds || 0))) ||
          ((b.seeds || 0) - (a.seeds || 0));
      });
    }
    return copy;
  }

  function todayISO(offsetDays) {
    var d = new Date();
    if (offsetDays) d.setDate(d.getDate() + offsetDays);
    return d.getFullYear() + '-' + String(d.getMonth() + 1).padStart(2, '0') + '-' + String(d.getDate()).padStart(2, '0');
  }

  function showBanner(msg, isError) {
    var el = $('status-banner');
    if (!msg) {
      el.classList.add('hidden');
      return;
    }
    el.textContent = msg;
    el.classList.toggle('error', Boolean(isError));
    el.classList.remove('hidden');
  }

  async function apiGet(path) {
    var res = await fetch(path);
    if (!res.ok) throw new Error('HTTP ' + res.status);
    return await res.json();
  }

  async function apiPost(path, body) {
    var res = await fetch(path, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(body || {})
    });
    if (!res.ok) {
      var errText = await res.text().catch(function () { return ''; });
      throw new Error(errText || ('HTTP ' + res.status));
    }
    return await res.json();
  }

  async function fetchJson(url) {
    var res = await fetch(url);
    if (!res.ok) throw new Error('HTTP ' + res.status);
    return await res.json();
  }

  async function fetchTmdbJson(pathAndQuery) {
    var lastErr = null;
    for (var i = 0; i < TMDB_BASES.length; i++) {
      try {
        return await fetchJson(TMDB_BASES[i] + pathAndQuery);
      } catch (err) {
        lastErr = err;
      }
    }
    throw lastErr || new Error('TMDB unreachable');
  }

  async function fetchYtsJson(pathAndQuery) {
    var lastErr = null;
    for (var i = 0; i < YTS_BASES.length; i++) {
      try {
        return await fetchJson(YTS_BASES[i] + pathAndQuery);
      } catch (err) {
        lastErr = err;
      }
    }
    throw lastErr || new Error('YTS unreachable');
  }

  async function fetchEztvJson(pathAndQuery) {
    var lastErr = null;
    for (var i = 0; i < EZTV_BASES.length; i++) {
      try {
        return await fetchJson(EZTV_BASES[i] + pathAndQuery);
      } catch (err) {
        lastErr = err;
      }
    }
    throw lastErr || new Error('EZTV unreachable');
  }

  function torrentioBase() {
    var u = (state.settings.torrentioBase || 'https://torrentio.strem.fun/').trim();
    return u.endsWith('/') ? u : u + '/';
  }

  function buildMagnet(hash, name, sources) {
    var seen = {};
    var trs = [];
    function add(t) {
      var clean = String(t || '').replace(/^tracker:/i, '').trim();
      if (!/^((udp|http|https|wss):\/\/)/i.test(clean)) return;
      if (!seen[clean] && trs.length < 16) {
        seen[clean] = true;
        trs.push(clean);
      }
    }
    if (Array.isArray(sources)) {
      sources.forEach(function (s) { if (String(s).indexOf('tracker:') === 0) add(s); });
    }
    DEFAULT_TRACKERS.forEach(add);
    return 'magnet:?xt=urn:btih:' + encodeURIComponent(hash) +
      '&dn=' + encodeURIComponent(name || hash) +
      trs.map(function (t) { return '&tr=' + encodeURIComponent(t); }).join('');
  }

  function detectQuality(nameText, titleText) {
    var c = ((nameText || '') + ' ' + (titleText || '')).toLowerCase();
    if (/2160p|2155p|\b4k\b|uhd|4320p/.test(c)) return '2160p';
    if (/1080p|1080i|fhd/.test(c)) return '1080p';
    if (/720p|\bhd\b/.test(c)) return '720p';
    return '480p';
  }

  function parseTorrentio(streams, isAnime) {
    if (!Array.isArray(streams)) return [];
    var out = [];
    for (var i = 0; i < streams.length; i++) {
      var s = streams[i];
      if (!s || !s.infoHash) continue;
      var titleStr = s.title || '';
      var filename = (s.behaviorHints && s.behaviorHints.filename) ? s.behaviorHints.filename : '';
      if (/readme\/readme\.mkv|\.(lnk|exe|bat|scr|zip|rar|msi)\b|password\s*required/i.test(titleStr + ' ' + filename)) {
        continue;
      }
      var displayTitle = titleStr.split('\n').map(function (x) { return x.trim(); }).filter(Boolean)[0] || filename || s.infoHash;
      var seedM = titleStr.match(/👤\s*(\d+)/);
      var sizeM = titleStr.match(/💾\s*([\d.]+\s*(?:TB|GB|MB|KB|B))/i);
      var provM = titleStr.match(/⚙️\s*([^\n]+)/);
      var seeds = seedM ? parseInt(seedM[1], 10) : 0;
      var filesize = sizeM ? sizeM[1].trim() : '';
      var provider = provM ? provM[1].trim() : 'Torrentio';
      var quality = detectQuality(s.name, displayTitle + ' ' + filename);

      var hasEn = /🇬🇧|🇺🇸|\b(eng|english|multi[\s._-]?audio|dual[\s._-]?audio|multi)\b/i.test(titleStr);
      var hasAnimeEn = isAnime && /multi[\s._-]?subs?|subsplease|erai-raws|nyaasi|judas|ember|asw|varyg/i.test(titleStr);
      var hasRu = /🇷🇺|🇺🇦|\b(rus|russian|ukr|ukrainian|rutor|rutracker|nnmclub|hurtom|hdrezka|lostfilm)\b/i.test(titleStr) || /[\u0400-\u04FF]{4,}/.test(titleStr);
      var ruOnly = hasRu && !hasEn && !hasAnimeEn;
      var isCam = /\b(cam|hdcam|hdts|\bts\b|telesync|\btc\b|telecine)\b/i.test(displayTitle + ' ' + filename);

      var score = Math.min(seeds, 2000);
      if (ruOnly) score -= 100000;
      else if (hasEn || hasAnimeEn) score += 5000;
      if (isCam) score -= 20000;
      if (isAnime && /subsplease|erai-raws|nyaasi/i.test(titleStr)) score += 1500;

      out.push({
        title: displayTitle,
        provider: provider,
        quality: quality,
        seeds: seeds,
        size: filesize,
        file: /\.(mkv|mp4|m4v|avi|mov|wmv|webm)$/i.test(filename) ? filename : '',
        magnet: buildMagnet(s.infoHash, filename || displayTitle, s.sources),
        uploadedAt: 0,
        score: score
      });
    }
    out.sort(function (a, b) { return b.score - a.score || b.seeds - a.seeds; });
    var seen = {};
    return out.filter(function (x) {
      var k = x.magnet.split('&')[0].toLowerCase();
      if (seen[k]) return false;
      seen[k] = true;
      return true;
    }).slice(0, 40);
  }

  async function fetchTmdbExternalIds(kind, tmdbId) {
    var key = kind + ':' + tmdbId;
    if (extIdCache.has(key)) return extIdCache.get(key);
    var path = '/' + kind + '/' + tmdbId + '/external_ids?api_key=' + encodeURIComponent(state.settings.tmdbKey);
    var data = await fetchTmdbJson(path);
    var out = { imdb_id: data.imdb_id || '', tvdb_id: data.tvdb_id ? String(data.tvdb_id) : '' };
    extIdCache.set(key, out);
    return out;
  }

  async function fetchCatalog(append) {
    if (state.tab === 'bookmarks') {
      state.items = state.userData.bookmarks.slice();
      state.hasMore = false;
      renderGrid();
      return;
    }
    if (state.tab === 'watched') {
      state.items = state.userData.watched.slice();
      state.hasMore = false;
      renderGrid();
      return;
    }
    if (!state.settings.tmdbKey) {
      showBanner('No TMDB API key found. Click the gear icon (Settings) to add a free TMDB v3 API key.', true);
      state.items = [];
      renderGrid();
      return;
    }

    showBanner('Loading ' + state.tab + '...');
    var apiKey = encodeURIComponent(state.settings.tmdbKey);
    var page = state.page;
    var today = todayISO(0);
    var url = '';

    if (state.tab === 'movies') {
      if (state.query) {
        url = '/search/movie?api_key=' + apiKey + '&include_adult=false&page=' + page + '&query=' + encodeURIComponent(state.query);
      } else if (state.sort === 'trending') {
        url = '/trending/movie/week?api_key=' + apiKey + '&page=' + page;
      } else if (state.sort === 'latest') {
        url = '/discover/movie?api_key=' + apiKey + '&include_adult=false&page=' + page + '&sort_by=primary_release_date.desc&primary_release_date.lte=' + today + '&vote_count.gte=2';
      } else if (state.sort === 'rating') {
        url = '/discover/movie?api_key=' + apiKey + '&include_adult=false&page=' + page + '&sort_by=vote_average.desc&vote_count.gte=200';
      } else {
        url = '/discover/movie?api_key=' + apiKey + '&include_adult=false&page=' + page + '&sort_by=popularity.desc&vote_count.gte=10';
      }
    } else if (state.tab === 'series') {
      if (state.query) {
        url = '/search/tv?api_key=' + apiKey + '&include_adult=false&page=' + page + '&query=' + encodeURIComponent(state.query);
      } else if (state.sort === 'trending') {
        url = '/trending/tv/week?api_key=' + apiKey + '&page=' + page;
      } else if (state.sort === 'latest') {
        url = '/discover/tv?api_key=' + apiKey + '&include_adult=false&page=' + page + '&sort_by=popularity.desc&air_date.gte=' + todayISO(-30) + '&air_date.lte=' + today;
      } else if (state.sort === 'rating') {
        url = '/discover/tv?api_key=' + apiKey + '&include_adult=false&page=' + page + '&sort_by=vote_average.desc&vote_count.gte=200';
      } else {
        url = '/discover/tv?api_key=' + apiKey + '&include_adult=false&page=' + page + '&sort_by=popularity.desc&vote_count.gte=10';
      }
    } else if (state.tab === 'anime') {
      if (state.query) {
        url = '/search/tv?api_key=' + apiKey + '&include_adult=false&page=' + page + '&query=' + encodeURIComponent(state.query);
      } else if (state.sort === 'trending') {
        url = '/discover/tv?api_key=' + apiKey + '&with_genres=16&with_original_language=ja&page=' + page + '&sort_by=popularity.desc&air_date.gte=' + todayISO(-180) + '&air_date.lte=' + today;
      } else if (state.sort === 'latest') {
        url = '/discover/tv?api_key=' + apiKey + '&with_genres=16&with_original_language=ja&page=' + page + '&sort_by=popularity.desc&air_date.gte=' + todayISO(-45) + '&air_date.lte=' + today;
      } else if (state.sort === 'rating') {
        url = '/discover/tv?api_key=' + apiKey + '&with_genres=16&with_original_language=ja&page=' + page + '&sort_by=vote_average.desc&vote_count.gte=200';
      } else {
        url = '/discover/tv?api_key=' + apiKey + '&with_genres=16&with_original_language=ja&page=' + page + '&sort_by=popularity.desc&vote_count.gte=40';
      }
    }

    try {
      var data = await fetchTmdbJson(url);
      var raw = Array.isArray(data.results) ? data.results : [];
      if (state.tab === 'anime' && state.query) {
        var ja = raw.filter(function (x) { return Array.isArray(x.genre_ids) && x.genre_ids.indexOf(16) !== -1 && x.original_language === 'ja'; });
        if (ja.length > 0) raw = ja;
      }
      var kind = state.tab === 'movies' ? 'movie' : 'show';
      var mapped = raw.map(function (m) {
        return {
          kind: kind,
          isAnime: state.tab === 'anime',
          tmdb_id: m.id,
          imdb_id: '',
          title: m.title || m.name || m.original_title || m.original_name || 'Untitled',
          year: String(m.release_date || m.first_air_date || '').slice(0, 4),
          rating: m.vote_average ? Math.round(m.vote_average * 10) / 10 : 0,
          poster: m.poster_path ? TMDB_IMG + '/w342' + m.poster_path : '',
          backdrop: m.backdrop_path ? TMDB_IMG + '/w1280' + m.backdrop_path : '',
          overview: m.overview || ''
        };
      });
      state.items = append ? state.items.concat(mapped) : mapped;
      state.hasMore = Boolean(data.total_pages && page < data.total_pages);
      showBanner('');
      renderGrid();
    } catch (err) {
      showBanner('Failed to fetch catalog: ' + err.message, true);
    }
  }

  function itemKey(item) {
    return (item.kind || 'movie') + ':' + (item.imdb_id || item.tmdb_id);
  }

  function isBookmarked(item) {
    var k = itemKey(item);
    return state.userData.bookmarks.some(function (x) { return itemKey(x) === k || (item.imdb_id && x.imdb_id === item.imdb_id); });
  }

  function isWatched(item) {
    var k = itemKey(item);
    return state.userData.watched.some(function (x) { return itemKey(x) === k || (item.imdb_id && x.imdb_id === item.imdb_id); });
  }

  function renderGrid() {
    var grid = $('grid-view');
    $('torrent-view').classList.add('hidden');
    grid.classList.remove('hidden');
    if (state.items.length === 0) {
      grid.innerHTML = '<div class="muted" style="padding:30px;">No items found.</div>';
      $('load-more-wrap').classList.add('hidden');
      return;
    }
    grid.innerHTML = state.items.map(function (item, idx) {
      var flag = isWatched(item) ? '<div class="card-flag">WATCHED</div>' : (isBookmarked(item) ? '<div class="card-flag">SAVED</div>' : '');
      var rating = item.rating ? '<div class="card-rating">&#9733; ' + esc(item.rating) + '</div>' : '';
      return '<div class="card" data-idx="' + idx + '">' +
        '<div class="card-poster-wrap">' +
          flag + rating +
          (item.poster ? '<img loading="lazy" src="' + esc(item.poster) + '" alt="">' : '<img alt="">') +
          '<div class="card-play-overlay"><div class="card-play-circle"><svg viewBox="0 0 24 24" width="20" height="20" fill="currentColor"><path d="M8 5v14l11-7z"/></svg></div></div>' +
        '</div>' +
        '<div class="card-meta">' +
          '<div class="card-title">' + esc(item.title) + '</div>' +
          '<div class="card-sub">' + esc(item.year || '') + (item.isAnime ? ' · Anime' : '') + '</div>' +
        '</div>' +
      '</div>';
    }).join('');
    grid.querySelectorAll('.card').forEach(function (card) {
      card.addEventListener('click', function () {
        openDetail(state.items[parseInt(card.dataset.idx, 10)]);
      });
    });
    $('load-more-wrap').classList.toggle('hidden', !state.hasMore);
  }

  async function fetchMovieStreams(imdbId) {
    try {
      var d = await fetchJson(torrentioBase() + 'stream/movie/' + encodeURIComponent(imdbId) + '.json');
      var parsed = parseTorrentio(d.streams, false);
      if (parsed.length > 0) return parsed;
    } catch (e) {}
    try {
      var yts = await fetchYtsJson('/api/v2/list_movies.json?query_term=' + encodeURIComponent(imdbId) + '&limit=5');
      var m = ((yts.data && yts.data.movies) || []).find(function (x) { return x.imdb_code === imdbId; });
      if (m && Array.isArray(m.torrents)) {
        return m.torrents.map(function (t) {
          var q = t.quality === '3D' ? '1080p' : t.quality;
          var title = m.title_english + ' (' + m.year + ') [' + q + ' ' + (t.type || 'WEB') + ']';
          var ts = parseUnixDate(t.date_uploaded_unix || t.date_uploaded);
          return { title: title, provider: 'YTS', quality: q, seeds: t.seeds || 0, size: t.size || '', file: '', magnet: buildMagnet(t.hash, title, []), uploadedAt: ts, score: t.seeds || 0 };
        }).sort(function (a, b) { return b.seeds - a.seeds; });
      }
    } catch (e) {}
    return [];
  }

  async function fetchEpisodeStreams(imdbId, season, episode, isAnime) {
    try {
      var d = await fetchJson(torrentioBase() + 'stream/series/' + encodeURIComponent(imdbId) + ':' + season + ':' + episode + '.json');
      var parsed = parseTorrentio(d.streams, isAnime);
      if (parsed.length > 0) return parsed;
    } catch (e) {}
    var numId = String(imdbId).replace(/^tt/i, '');
    if (/^\d+$/.test(numId)) {
      try {
        var ez = await fetchEztvJson('/api/get-torrents?imdb_id=' + numId + '&limit=100&page=1');
        return ((ez.torrents) || []).filter(function (r) {
          return String(r.season) === String(season) && String(r.episode) === String(episode);
        }).map(function (r) {
          var seeds = parseInt(r.seeds, 10) || 0;
          return { title: r.title, provider: 'EZTV', quality: detectQuality('', r.title), seeds: seeds, size: formatBytes(r.size_bytes), file: '', magnet: r.magnet_url, uploadedAt: parseUnixDate(r.date_released_unix), score: seeds };
        }).sort(function (a, b) { return b.seeds - a.seeds; });
      } catch (e) {}
    }
    return [];
  }

  function populateQualitySelect(streams) {
    state.detailStreams = streams;
    var qSel = $('quality-select');
    var bestByQ = {};
    streams.forEach(function (s) {
      if (!bestByQ[s.quality]) bestByQ[s.quality] = s;
    });
    var order = ['1080p', '720p', '2160p', '480p'].filter(function (q) { return bestByQ[q]; });
    qSel.innerHTML = order.length
      ? order.map(function (q) { return '<option value="' + q + '">' + q + ' (' + bestByQ[q].seeds + ' seeds · ' + esc(bestByQ[q].size || '?') + ')</option>'; }).join('')
      : '<option value="">No streams found</option>';
    $('watch-btn').disabled = order.length === 0;
    renderMoreStreams();
  }

  function renderMoreStreams() {
    var box = $('more-streams');
    var note = $('streams-date-note');
    if (state.detailStreams.length === 0) {
      if (note) note.classList.add('hidden');
      box.innerHTML = '<div class="muted">No streams available yet.</div>';
      return;
    }
    var hasDates = state.detailStreams.some(function (s) { return (Number(s.uploadedAt) || 0) > 0; });
    if (note) note.classList.toggle('hidden', hasDates);
    var sorted = sortStreamsList(state.detailStreams, state.streamsSort);
    box.innerHTML = sorted.map(function (s, idx) {
      return '<div class="t-row">' +
        '<div class="t-name-wrap">' +
          '<div class="t-name" title="' + esc(s.title) + '">' + esc(s.title) + '</div>' +
        '</div>' +
        '<button class="eye-btn" data-eye-idx="' + idx + '" title="Preview picture quality" aria-label="Preview picture quality">' + EYE_SVG + '</button>' +
        '<div class="muted">' + esc(s.provider) + '</div>' +
        '<div>' + esc(s.quality) + '</div>' +
        '<div class="t-seeds">&#9650; ' + s.seeds + '</div>' +
        '<div class="muted">' + esc(s.size) + '</div>' +
        '<div class="muted t-date" title="' + esc(fullDateTitle(s.uploadedAt)) + '">' + esc(formatUploaded(s.uploadedAt)) + '</div>' +
        '<button class="btn small primary" data-stream-idx="' + idx + '">Play</button>' +
      '</div>';
    }).join('');
    box.querySelectorAll('button[data-eye-idx]').forEach(function (btn) {
      btn.addEventListener('click', function () {
        var s = sorted[parseInt(btn.dataset.eyeIdx, 10)];
        openPreview(s, state.detail.title + (state.selectedEpisode ? ' S' + state.selectedEpisode.season + 'E' + state.selectedEpisode.episode : ''), state.detail.imdb_id);
      });
    });
    box.querySelectorAll('button[data-stream-idx]').forEach(function (btn) {
      btn.addEventListener('click', function () {
        var s = sorted[parseInt(btn.dataset.streamIdx, 10)];
        startPlayback(s.magnet, state.detail.title + (state.selectedEpisode ? ' S' + state.selectedEpisode.season + 'E' + state.selectedEpisode.episode : ''), s.file);
      });
    });
  }

  function parseReleaseSpecs(s) {
    var txt = ((s && s.title) || '') + ' ' + ((s && s.file) || '');
    var low = txt.toLowerCase();
    var pills = [];
    pills.push({ text: (s && s.quality) || detectQuality('', txt), cls: 'accent' });

    var isCam = /\b(hdcam|camrip|cam|hdts|telesync|\bts\b|telecine|\btc\b|scr|dvdscr)\b/.test(low);
    var source = '';
    if (/\bremux\b/.test(low)) source = 'REMUX';
    else if (/\bblu[\s._-]?ray|bdrip|brrip\b/.test(low)) source = 'BluRay';
    else if (/\bweb[\s._-]?dl\b/.test(low)) source = 'WEB-DL';
    else if (/\bweb[\s._-]?rip\b/.test(low)) source = 'WEBRip';
    else if (/\bhdtv\b/.test(low)) source = 'HDTV';
    else if (/\bhdcam|camrip|cam\b/.test(low)) source = 'HDCAM / CAM';
    else if (/\bhdts|telesync|\bts\b\b/.test(low)) source = 'Telesync (TS)';
    if (source) pills.push({ text: source, cls: isCam ? 'warn' : 'good' });

    if (/\b(dolby[\s._-]?vision|dovi|\bdv\b)\b/.test(low)) pills.push({ text: 'Dolby Vision', cls: 'accent' });
    if (/\bhdr10\+\b/.test(low)) pills.push({ text: 'HDR10+', cls: 'accent' });
    else if (/\bhdr10|\bhdr\b/.test(low)) pills.push({ text: 'HDR', cls: 'accent' });
    if (/\b10[\s._-]?bit\b/.test(low)) pills.push({ text: '10-bit', cls: '' });

    if (/\b(hevc|x265|h\.?265)\b/.test(low)) pills.push({ text: 'HEVC / x265', cls: '' });
    else if (/\bav1\b/.test(low)) pills.push({ text: 'AV1', cls: '' });
    else if (/\b(x264|h\.?264|avc)\b/.test(low)) pills.push({ text: 'H.264 / x264', cls: '' });

    if (/\batmos\b/.test(low)) pills.push({ text: 'Atmos', cls: '' });
    else if (/\btruehd\b/.test(low)) pills.push({ text: 'TrueHD', cls: '' });
    else if (/\bdts[\s._-]?hd\b/.test(low)) pills.push({ text: 'DTS-HD', cls: '' });
    else if (/\b(eac3|ddp5\.?1|dd\+)\b/.test(low)) pills.push({ text: 'EAC3 5.1', cls: '' });
    else if (/\baac\b/.test(low)) pills.push({ text: 'AAC', cls: '' });

    if (s && s.size) pills.push({ text: s.size, cls: '' });
    if (s && s.seeds !== undefined) pills.push({ text: '▲ ' + s.seeds + ' seeds', cls: s.seeds > 10 ? 'good' : '' });
    if (s && s.provider) pills.push({ text: s.provider, cls: '' });

    var verdict = null;
    if (isCam) verdict = { cls: 'warn', text: 'Warning: Camera / Telesync release — likely dark, shaky theater picture quality.' };
    else if (source === 'REMUX' || source === 'BluRay' || source === 'WEB-DL') verdict = { cls: 'good', text: 'Clean digital/disc source (' + source + '). Capture live frames below to inspect this exact encode.' };
    return { pills: pills, verdict: verdict };
  }

  async function fetchYtsScreenshots(imdbId) {
    if (!imdbId) return [];
    if (ytsShotsCache[imdbId]) return ytsShotsCache[imdbId];
    try {
      var list = await fetchYtsJson('/api/v2/list_movies.json?query_term=' + encodeURIComponent(imdbId) + '&limit=3');
      var m = ((list.data && list.data.movies) || []).find(function (x) { return x.imdb_code === imdbId; });
      if (!m || !m.id) return [];
      var det = await fetchYtsJson('/api/v2/movie_details.json?movie_id=' + m.id + '&with_images=true');
      var mv = (det.data && det.data.movie) || {};
      var shots = [mv.large_screenshot_image1, mv.large_screenshot_image2, mv.large_screenshot_image3].filter(Boolean);
      ytsShotsCache[imdbId] = shots;
      return shots;
    } catch (e) {
      return [];
    }
  }

  function renderPreviewImages(container, urls) {
    container.innerHTML = urls.map(function (u) {
      return '<img src="' + esc(u) + '" alt="Release preview frame" loading="lazy">';
    }).join('');
    container.querySelectorAll('img').forEach(function (img) {
      img.addEventListener('click', function () {
        $('lightbox-img').src = img.src;
        $('lightbox').classList.remove('hidden');
      });
    });
  }

  async function openPreview(stream, playTitle, imdbId) {
    if (!stream) return;
    state.previewStream = stream;
    state.previewTitle = playTitle || stream.title;
    $('preview-title').textContent = stream.title || state.previewTitle;
    var specs = parseReleaseSpecs(stream);
    var vEl = $('preview-verdict');
    if (specs.verdict) {
      vEl.textContent = specs.verdict.text;
      vEl.className = 'preview-verdict ' + specs.verdict.cls;
    } else {
      vEl.className = 'preview-verdict hidden';
    }
    $('preview-specs').innerHTML = specs.pills.map(function (p) {
      return '<span class="spec-pill ' + p.cls + '">' + esc(p.text) + '</span>';
    }).join('');

    $('preview-live-grid').innerHTML = '';
    $('preview-live-status').innerHTML = 'Click <b>Capture Live Frames</b> to pull 3 real frames directly from this exact torrent (~10–25s).';
    $('preview-capture-btn').disabled = false;
    $('preview-ref-section').classList.add('hidden');
    $('preview-ref-grid').innerHTML = '';
    $('preview-modal').classList.remove('hidden');

    // Auto-fetch YTS screenshots for movies when IMDb ID is known
    var targetImdb = imdbId || '';
    if (!targetImdb && /tt\d{7,}/i.test(stream.title || '')) {
      targetImdb = (stream.title.match(/tt\d{7,}/i) || [''])[0];
    }
    if (targetImdb) {
      var shots = await fetchYtsScreenshots(targetImdb);
      if (shots.length && state.previewStream === stream) {
        var isYts = /yts/i.test(stream.provider || '');
        $('preview-ref-label').textContent = isYts
          ? 'Actual YTS Release Screenshots (click to zoom)'
          : 'Reference YTS Screenshots for this Movie (use Live Capture above for this exact release)';
        $('preview-ref-section').classList.remove('hidden');
        renderPreviewImages($('preview-ref-grid'), shots);
      }
    }
  }

  async function captureLivePreview() {
    var stream = state.previewStream;
    if (!stream || !stream.magnet) return;
    $('preview-capture-btn').disabled = true;
    $('preview-live-grid').innerHTML = '';
    $('preview-live-status').textContent = 'Connecting to torrent and capturing 3 real frames via VLC...';
    try {
      var res = await apiPost('/api/preview', {
        magnet: stream.magnet,
        preferredFile: stream.file || ''
      });
      if (state.previewStream !== stream) return;
      if (Array.isArray(res.frames) && res.frames.length > 0) {
        $('preview-live-status').textContent = 'Captured ' + res.frames.length + ' real frame(s) from this exact release (' + (res.fileName || 'video') + '). Click any image to zoom.';
        renderPreviewImages($('preview-live-grid'), res.frames);
      } else {
        $('preview-live-status').textContent = res.error || 'No frames could be captured (torrent may have few seeders or VLC is unavailable).';
      }
    } catch (err) {
      if (state.previewStream !== stream) return;
      $('preview-live-status').textContent = 'Live capture unavailable on this build: ' + err.message;
    } finally {
      $('preview-capture-btn').disabled = false;
    }
  }

  function updateDetailButtons() {
    var item = state.detail;
    if (!item) return;
    $('bookmark-btn').textContent = isBookmarked(item) ? 'Favorited' : 'Favorite';
    $('watched-btn').textContent = isWatched(item) ? 'Watched' : 'Mark Watched';
  }

  async function openDetail(item) {
    state.detail = Object.assign({}, item);
    state.selectedEpisode = null;
    $('detail-modal').classList.remove('hidden');
    $('more-streams-wrap').classList.add('hidden');
    $('series-picker').classList.add('hidden');
    $('detail-hero').style.backgroundImage = item.backdrop ? 'url("' + item.backdrop + '")' : (item.poster ? 'url("' + item.poster + '")' : 'none');
    $('detail-poster').src = item.poster || '';
    $('detail-title').textContent = item.title;
    $('detail-meta').textContent = [item.year, item.rating ? '★ ' + item.rating : '', item.isAnime ? 'Anime' : (item.kind === 'movie' ? 'Movie' : 'Series')].filter(Boolean).join(' · ');
    $('detail-overview').textContent = item.overview || '';
    $('quality-select').innerHTML = '<option>Loading streams...</option>';
    $('watch-btn').disabled = true;
    updateDetailButtons();

    try {
      if (!state.detail.imdb_id && state.detail.tmdb_id && state.settings.tmdbKey) {
        var ext = await fetchTmdbExternalIds(item.kind === 'movie' ? 'movie' : 'tv', item.tmdb_id);
        state.detail.imdb_id = ext.imdb_id;
      }
      if (!state.detail.imdb_id) {
        $('quality-select').innerHTML = '<option>No IMDb ID</option>';
        return;
      }
      if (item.kind === 'movie') {
        var streams = await fetchMovieStreams(state.detail.imdb_id);
        populateQualitySelect(streams);
      } else {
        var metaRes = await fetchJson(CINEMETA_BASE + '/meta/series/' + encodeURIComponent(state.detail.imdb_id) + '.json');
        var videos = ((metaRes.meta && metaRes.meta.videos) || []).filter(function (v) { return v.season !== undefined && v.episode !== undefined; });
        var regular = videos.filter(function (v) { return Number(v.season) > 0; });
        var chosen = regular.length ? regular : videos;
        var nowMs = Date.now() + 86400000;
        var aired = chosen.filter(function (v) { return !v.released || Date.parse(v.released) <= nowMs; });
        if (aired.length) chosen = aired;
        chosen.sort(function (a, b) { return (a.season - b.season) || (a.episode - b.episode); });

        var bySeason = {};
        chosen.forEach(function (v) {
          var s = String(v.season);
          if (!bySeason[s]) bySeason[s] = [];
          bySeason[s].push(v);
        });
        var seasons = Object.keys(bySeason).sort(function (a, b) { return Number(a) - Number(b); });
        if (!seasons.length) {
          $('quality-select').innerHTML = '<option>No episodes yet</option>';
          return;
        }
        $('series-picker').classList.remove('hidden');
        var sSel = $('season-select');
        sSel.innerHTML = seasons.map(function (s) { return '<option value="' + s + '">Season ' + s + '</option>'; }).join('');
        sSel.value = seasons[seasons.length - 1];

        function drawEpisodes() {
          var eps = bySeason[sSel.value] || [];
          var el = $('episode-list');
          el.innerHTML = eps.map(function (ep, i) {
            return '<div class="ep-row" data-ep-idx="' + i + '"><span><b>E' + ep.episode + '</b> · ' + esc(ep.name || ep.title || 'Episode ' + ep.episode) + '</span><span class="muted">' + esc(String(ep.released || '').slice(0, 10)) + '</span></div>';
          }).join('');
          el.querySelectorAll('.ep-row').forEach(function (row) {
            row.addEventListener('click', function () {
              el.querySelectorAll('.ep-row').forEach(function (r) { r.classList.remove('active'); });
              row.classList.add('active');
              var ep = eps[parseInt(row.dataset.epIdx, 10)];
              selectEpisode(ep);
            });
          });
          if (eps.length) {
            var lastRow = el.querySelectorAll('.ep-row')[eps.length - 1];
            lastRow.classList.add('active');
            selectEpisode(eps[eps.length - 1]);
          }
        }
        sSel.onchange = drawEpisodes;
        drawEpisodes();
      }
    } catch (err) {
      $('quality-select').innerHTML = '<option>Error loading</option>';
      showBanner('Detail error: ' + err.message, true);
    }
  }

  async function selectEpisode(ep) {
    state.selectedEpisode = ep;
    $('quality-select').innerHTML = '<option>Loading streams...</option>';
    $('watch-btn').disabled = true;
    var streams = await fetchEpisodeStreams(state.detail.imdb_id, ep.season, ep.episode, state.detail.isAnime);
    if (state.selectedEpisode !== ep) return;
    populateQualitySelect(streams);
  }

  async function runDirectTorrentSearch(query) {
    var q = (query || '').trim();
    if (!q) return;
    $('torrent-page-input').value = q;
    $('torrent-search').value = q;
    if (q.indexOf('magnet:?') === 0) {
      startPlayback(q, 'Magnet Stream', '');
      return;
    }

    var category = $('torrent-category').value || 'All';
    $('torrent-results').innerHTML = '<div class="muted" style="padding:16px;">Searching live torrent APIs...</div>';

    var tasks = [];
    // apibay.org
    tasks.push((async function () {
      var cat = category === 'All' ? '0' : '200';
      var rows = await fetchJson('https://apibay.org/q.php?q=' + encodeURIComponent(q) + '&cat=' + cat);
      if (!Array.isArray(rows)) return [];
      rows = rows.filter(function (r) { return r && r.id !== '0' && r.info_hash && r.info_hash !== '0000000000000000000000000000000000000000'; });
      if (rows.length === 0 && cat !== '0') {
        rows = await fetchJson('https://apibay.org/q.php?q=' + encodeURIComponent(q) + '&cat=0');
        rows = Array.isArray(rows) ? rows.filter(function (r) { return r && r.id !== '0' && r.info_hash && r.info_hash !== '0000000000000000000000000000000000000000'; }) : [];
      }
      return rows.slice(0, 50).map(function (r) {
        return { title: r.name, provider: 'TPB API', quality: detectQuality('', r.name), seeds: parseInt(r.seeders, 10) || 0, size: formatBytes(r.size), file: '', magnet: buildMagnet(r.info_hash, r.name, []), uploadedAt: parseUnixDate(r.added) };
      });
    })().catch(function () { return []; }));

    // yts (movies-api.accel.li / yts.pw)
    if (category === 'All' || category === 'Movies') {
      tasks.push((async function () {
        var d = await fetchYtsJson('/api/v2/list_movies.json?query_term=' + encodeURIComponent(q) + '&limit=12');
        var out = [];
        ((d.data && d.data.movies) || []).forEach(function (m) {
          (m.torrents || []).forEach(function (t) {
            var title = (m.title_english || m.title) + ' (' + m.year + ') [' + t.quality + ' ' + t.type + ']';
            out.push({ title: title, provider: 'YTS', quality: t.quality, seeds: t.seeds || 0, size: t.size || '', file: '', magnet: buildMagnet(t.hash, title, []), uploadedAt: parseUnixDate(t.date_uploaded_unix || t.date_uploaded) });
          });
        });
        return out;
      })().catch(function () { return []; }));
    }

    // subsplease.org
    if (category === 'All' || category === 'Anime') {
      tasks.push((async function () {
        var d = await fetchJson('https://subsplease.org/api/?f=search&tz=UTC&s=' + encodeURIComponent(q));
        var out = [];
        Object.keys(d || {}).slice(0, 10).forEach(function (k) {
          var e = d[k];
          var ts = parseUnixDate(e && e.release_date);
          ((e && e.downloads) || []).forEach(function (dl) {
            var xl = (dl.magnet || '').match(/[?&]xl=(\d+)/);
            out.push({ title: '[SubsPlease] ' + e.show + ' - ' + e.episode + ' (' + dl.res + 'p)', provider: 'SubsPlease', quality: dl.res + 'p', seeds: 1, size: xl ? formatBytes(xl[1]) : '', file: '', magnet: dl.magnet, uploadedAt: ts });
          });
        });
        return out;
      })().catch(function () { return []; }));
    }

    var all = (await Promise.all(tasks)).reduce(function (a, b) { return a.concat(b); }, []);
    var seen = {};
    state.torrentResults = all.filter(function (x) {
      var k = (x.magnet || '').split('&')[0].toLowerCase();
      if (!k || seen[k]) return false;
      seen[k] = true;
      return true;
    });
    renderTorrentResults();
  }

  function renderTorrentResults() {
    var box = $('torrent-results');
    if (!state.torrentResults.length) {
      box.innerHTML = '<div class="muted" style="padding:16px;">No torrents found.</div>';
      return;
    }
    var sorted = sortStreamsList(state.torrentResults, state.torrentSort);
    box.innerHTML = sorted.map(function (s, idx) {
      return '<div class="t-row">' +
        '<div class="t-name-wrap">' +
          '<div class="t-name" title="' + esc(s.title) + '">' + esc(s.title) + '</div>' +
        '</div>' +
        '<button class="eye-btn" data-teye-idx="' + idx + '" title="Preview picture quality" aria-label="Preview picture quality">' + EYE_SVG + '</button>' +
        '<div class="muted">' + esc(s.provider) + '</div>' +
        '<div>' + esc(s.quality) + '</div>' +
        '<div class="t-seeds">&#9650; ' + s.seeds + '</div>' +
        '<div class="muted">' + esc(s.size) + '</div>' +
        '<div class="muted t-date" title="' + esc(fullDateTitle(s.uploadedAt)) + '">' + esc(formatUploaded(s.uploadedAt)) + '</div>' +
        '<button class="btn small primary" data-tidx="' + idx + '">Play</button>' +
      '</div>';
    }).join('');
    box.querySelectorAll('button[data-teye-idx]').forEach(function (btn) {
      btn.addEventListener('click', function () {
        var s = sorted[parseInt(btn.dataset.teyeIdx, 10)];
        openPreview(s, s.title, '');
      });
    });
    box.querySelectorAll('button[data-tidx]').forEach(function (btn) {
      btn.addEventListener('click', function () {
        var s = sorted[parseInt(btn.dataset.tidx, 10)];
        startPlayback(s.magnet, s.title, s.file, $('torrent-player-select').value);
      });
    });
  }

  async function startPlayback(magnet, title, preferredFile, playerOverride) {
    var player = playerOverride || $('player-select').value || state.settings.defaultPlayer || 'internal';
    state.activeMagnet = magnet;
    state.activeTitle = title || 'Stream';
    $('stream-bar').classList.remove('hidden');
    $('stream-title').textContent = state.activeTitle;
    $('stream-stats').textContent = 'Starting torrent sequentially & waiting for metadata...';
    $('stream-progress').style.width = '2%';
    startStatusPolling();

    try {
      var res = await apiPost('/api/play', {
        magnet: magnet,
        title: title,
        preferredFile: preferredFile || '',
        player: player
      });
      state.activeStreamUrl = res.streamUrl || '';
      if (player === 'internal' && res.streamUrl) {
        $('player-title').textContent = state.activeTitle;
        $('internal-video').src = res.streamUrl;
        $('player-overlay').classList.remove('hidden');
        $('stream-show-internal').classList.add('hidden');
      } else {
        $('stream-show-internal').classList.toggle('hidden', !res.streamUrl);
      }
      startStatusPolling();
    } catch (err) {
      showBanner('Playback failed: ' + err.message, true);
      $('stream-stats').textContent = 'Error: ' + err.message;
    }
  }

  function startStatusPolling() {
    if (state.streamPoll) clearInterval(state.streamPoll);
    state.streamPoll = setInterval(async function () {
      try {
        var st = await apiGet('/api/stream-status');
        if (!st.active) {
          clearInterval(state.streamPoll);
          state.streamPoll = null;
          return;
        }
        var speed = formatBytes(st.downloadRate || 0) + '/s';
        var pct = Number(st.progress || 0);
        $('stream-progress').style.width = Math.min(100, Math.max(2, pct)).toFixed(1) + '%';
        $('stream-stats').textContent = (st.status || 'Streaming') + ' · ' + pct.toFixed(1) + '% · ' + speed + ' · ' + (st.peers || 0) + ' peers';
      } catch (e) {}
    }, 1000);
  }

  async function stopPlayback() {
    if (state.streamPoll) { clearInterval(state.streamPoll); state.streamPoll = null; }
    $('internal-video').pause();
    $('internal-video').removeAttribute('src');
    $('internal-video').load();
    $('player-overlay').classList.add('hidden');
    $('stream-bar').classList.add('hidden');
    try { await apiPost('/api/stop', {}); } catch (e) {}
  }

  function fillPlayerSelects() {
    var html = state.players.map(function (p) {
      return '<option value="' + esc(p.id) + '">' + esc(p.name) + '</option>';
    }).join('');
    ['player-select', 'torrent-player-select', 'set-default-player'].forEach(function (id) {
      $(id).innerHTML = html;
      $(id).value = state.settings.defaultPlayer || 'internal';
    });
  }

  function switchTab(tab) {
    state.tab = tab;
    state.page = 1;
    document.querySelectorAll('.tab').forEach(function (b) {
      b.classList.toggle('active', b.dataset.tab === tab);
    });
    if (tab === 'torrents') {
      $('grid-view').classList.add('hidden');
      $('load-more-wrap').classList.add('hidden');
      $('torrent-view').classList.remove('hidden');
      showBanner('');
    } else {
      fetchCatalog(false);
    }
  }

  async function saveUserData() {
    try { await apiPost('/api/state', state.userData); } catch (e) {}
  }

  async function init() {
    try {
      var health = await apiGet('/api/health');
      $('engine-badge').textContent = health.engine || 'ready';
      if (health.appName) $('app-name').textContent = health.appName;
    } catch (e) {
      $('engine-badge').textContent = 'offline';
    }
    try {
      var p = await apiGet('/api/players');
      state.players = p.players || [{ id: 'internal', name: 'Internal Player' }];
    } catch (e) {
      state.players = [{ id: 'internal', name: 'Internal Player' }];
    }
    try {
      var s = await apiGet('/api/settings');
      state.settings = Object.assign(state.settings, s);
    } catch (e) {}
    try {
      var ud = await apiGet('/api/state');
      state.userData = Object.assign(state.userData, ud);
    } catch (e) {}
    fillPlayerSelects();

    // Wire events
    document.querySelectorAll('.tab').forEach(function (b) {
      b.addEventListener('click', function () {
        state.query = '';
        $('catalog-search').value = '';
        switchTab(b.dataset.tab);
      });
    });
    $('sort-select').addEventListener('change', function () {
      state.sort = $('sort-select').value;
      state.page = 1;
      fetchCatalog(false);
    });
    $('catalog-search-form').addEventListener('submit', function (e) {
      e.preventDefault();
      state.query = $('catalog-search').value.trim();
      state.page = 1;
      if (state.tab === 'torrents' || state.tab === 'bookmarks' || state.tab === 'watched') {
        switchTab('movies');
      } else {
        fetchCatalog(false);
      }
    });
    $('torrent-search-form').addEventListener('submit', function (e) {
      e.preventDefault();
      var q = $('torrent-search').value.trim();
      if (!q) return;
      switchTab('torrents');
      runDirectTorrentSearch(q);
    });
    $('torrent-page-search-btn').addEventListener('click', function () {
      runDirectTorrentSearch($('torrent-page-input').value);
    });
    $('torrent-page-input').addEventListener('keydown', function (e) {
      if (e.key === 'Enter') runDirectTorrentSearch($('torrent-page-input').value);
    });
    $('torrent-play-magnet-btn').addEventListener('click', function () {
      var v = $('torrent-page-input').value.trim();
      if (v) startPlayback(v, 'Magnet Stream', '', $('torrent-player-select').value);
    });
    $('torrent-sort').addEventListener('change', function () {
      state.torrentSort = $('torrent-sort').value;
      renderTorrentResults();
    });
    $('streams-sort').addEventListener('change', function () {
      state.streamsSort = $('streams-sort').value;
      renderMoreStreams();
    });
    $('load-more-btn').addEventListener('click', function () {
      state.page += 1;
      fetchCatalog(true);
    });

    $('detail-close').addEventListener('click', function () { $('detail-modal').classList.add('hidden'); });
    $('detail-modal').querySelector('.modal-backdrop').addEventListener('click', function () { $('detail-modal').classList.add('hidden'); });
    $('quality-eye-btn').addEventListener('click', function () {
      var q = $('quality-select').value;
      var chosen = state.detailStreams.find(function (s) { return s.quality === q; }) || state.detailStreams[0];
      if (chosen && state.detail) {
        openPreview(chosen, state.detail.title + (state.selectedEpisode ? ' S' + state.selectedEpisode.season + 'E' + state.selectedEpisode.episode : ''), state.detail.imdb_id);
      }
    });
    $('preview-close').addEventListener('click', function () { $('preview-modal').classList.add('hidden'); state.previewStream = null; });
    $('preview-modal').querySelector('.modal-backdrop').addEventListener('click', function () { $('preview-modal').classList.add('hidden'); state.previewStream = null; });
    $('preview-capture-btn').addEventListener('click', captureLivePreview);
    $('preview-watch-btn').addEventListener('click', function () {
      var s = state.previewStream;
      if (s) {
        $('preview-modal').classList.add('hidden');
        startPlayback(s.magnet, state.previewTitle || s.title, s.file);
      }
    });
    $('lightbox').addEventListener('click', function () { $('lightbox').classList.add('hidden'); });

    $('watch-btn').addEventListener('click', function () {
      var q = $('quality-select').value;
      var chosen = state.detailStreams.find(function (s) { return s.quality === q; }) || state.detailStreams[0];
      if (chosen) {
        startPlayback(chosen.magnet, state.detail.title + (state.selectedEpisode ? ' S' + state.selectedEpisode.season + 'E' + state.selectedEpisode.episode : ''), chosen.file);
      }
    });
    $('more-torrents-btn').addEventListener('click', function () {
      $('more-streams-wrap').classList.toggle('hidden');
    });
    $('bookmark-btn').addEventListener('click', function () {
      var item = state.detail;
      var k = itemKey(item);
      if (isBookmarked(item)) {
        state.userData.bookmarks = state.userData.bookmarks.filter(function (x) { return itemKey(x) !== k; });
      } else {
        state.userData.bookmarks.unshift(Object.assign({}, item));
      }
      updateDetailButtons();
      saveUserData();
    });
    $('watched-btn').addEventListener('click', function () {
      var item = state.detail;
      var k = itemKey(item);
      if (isWatched(item)) {
        state.userData.watched = state.userData.watched.filter(function (x) { return itemKey(x) !== k; });
      } else {
        state.userData.watched.unshift(Object.assign({}, item));
      }
      updateDetailButtons();
      saveUserData();
    });

    $('player-close').addEventListener('click', stopPlayback);
    $('stream-stop').addEventListener('click', stopPlayback);
    $('player-open-vlc').addEventListener('click', function () {
      var ext = state.players.find(function (p) { return p.id !== 'internal'; });
      var target = ext ? ext.id : 'vlc';
      $('internal-video').pause();
      $('player-overlay').classList.add('hidden');
      apiPost('/api/play', { magnet: state.activeMagnet, title: state.activeTitle, player: target }).catch(function (e) { showBanner(e.message, true); });
      $('stream-show-internal').classList.remove('hidden');
    });
    $('stream-open-ext').addEventListener('click', function () {
      var ext = state.players.find(function (p) { return p.id !== 'internal'; });
      if (ext && state.activeMagnet) {
        apiPost('/api/play', { magnet: state.activeMagnet, title: state.activeTitle, player: ext.id }).catch(function (e) { showBanner(e.message, true); });
      }
    });
    $('stream-show-internal').addEventListener('click', function () {
      if (state.activeStreamUrl) {
        $('internal-video').src = state.activeStreamUrl;
        $('player-overlay').classList.remove('hidden');
        $('stream-show-internal').classList.add('hidden');
      }
    });

    $('settings-btn').addEventListener('click', function () {
      $('set-default-player').value = state.settings.defaultPlayer || 'internal';
      $('set-custom-player').value = state.settings.customPlayerPath || '';
      $('set-tmdb-key').value = state.settings.tmdbKey || '';
      $('set-torrentio').value = state.settings.torrentioBase || 'https://torrentio.strem.fun/';
      $('set-download-dir').value = state.settings.downloadDir || '';
      $('settings-msg').textContent = '';
      $('settings-modal').classList.remove('hidden');
    });
    $('settings-close').addEventListener('click', function () { $('settings-modal').classList.add('hidden'); });
    $('settings-modal').querySelector('.modal-backdrop').addEventListener('click', function () { $('settings-modal').classList.add('hidden'); });
    $('settings-save-btn').addEventListener('click', async function () {
      var next = {
        defaultPlayer: $('set-default-player').value,
        customPlayerPath: $('set-custom-player').value.trim(),
        tmdbKey: $('set-tmdb-key').value.trim(),
        torrentioBase: $('set-torrentio').value.trim() || 'https://torrentio.strem.fun/',
        downloadDir: $('set-download-dir').value.trim()
      };
      try {
        var saved = await apiPost('/api/settings', next);
        state.settings = Object.assign(state.settings, saved);
        var p = await apiGet('/api/players');
        state.players = p.players || state.players;
        fillPlayerSelects();
        $('settings-msg').textContent = 'Saved!';
        if (state.tab === 'movies' || state.tab === 'series' || state.tab === 'anime') {
          fetchCatalog(false);
        }
      } catch (e) {
        $('settings-msg').textContent = 'Error: ' + e.message;
      }
    });

    document.addEventListener('keydown', function (e) {
      if (e.key === 'Escape') {
        if (!$('lightbox').classList.contains('hidden')) $('lightbox').classList.add('hidden');
        else if (!$('preview-modal').classList.contains('hidden')) { $('preview-modal').classList.add('hidden'); state.previewStream = null; }
        else if (!$('player-overlay').classList.contains('hidden')) stopPlayback();
        else if (!$('settings-modal').classList.contains('hidden')) $('settings-modal').classList.add('hidden');
        else if (!$('detail-modal').classList.contains('hidden')) $('detail-modal').classList.add('hidden');
      }
    });

    fetchCatalog(false);
  }

  document.addEventListener('DOMContentLoaded', init);
})();
