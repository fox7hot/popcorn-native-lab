(function () {
  if (window.__IS_TV__) {
    document.body.classList.add('tv-mode');
  }

  // Update desktop-centric Settings placeholders when running on Android
  if (window.__IS_ANDROID__) {
    var cp = document.getElementById('set-custom-player');
    if (cp) {
      cp.placeholder = 'Optional package ID, e.g. org.videolan.vlc';
      var cpLbl = cp.closest('label');
      if (cpLbl && cpLbl.firstChild && cpLbl.firstChild.nodeType === 3) {
        cpLbl.firstChild.textContent = 'Custom Player Package ID (optional)\n          ';
      }
    }
    var tk = document.getElementById('set-tmdb-key');
    if (tk) {
      tk.placeholder = 'Paste free TMDB v3 API key';
      var tkLbl = tk.closest('label');
      if (tkLbl && tkLbl.firstChild && tkLbl.firstChild.nodeType === 3) {
        tkLbl.firstChild.textContent = 'TMDB v3 API Key (required for catalog)\n          ';
      }
    }
    var dd = document.getElementById('set-download-dir');
    if (dd) {
      dd.placeholder = 'App cache directory (auto-cleaned)';
    }
  }

  function isVisible(el) {
    if (!el || el.disabled) return false;
    var r = el.getBoundingClientRect();
    if (r.width === 0 || r.height === 0) return false;
    var s = window.getComputedStyle(el);
    return s.display !== 'none' && s.visibility !== 'hidden' && s.opacity !== '0';
  }

  function activeScope() {
    var ids = ['player-overlay', 'settings-modal', 'detail-modal'];
    for (var i = 0; i < ids.length; i++) {
      var el = document.getElementById(ids[i]);
      if (el && !el.classList.contains('hidden')) return el;
    }
    return document.body;
  }

  function focusables(scope) {
    var nodes = scope.querySelectorAll('button, select, input, a[href], .card, .ep-row, [tabindex]');
    var out = [];
    for (var i = 0; i < nodes.length; i++) {
      var el = nodes[i];
      if (!el.hasAttribute('tabindex') && (el.classList.contains('card') || el.classList.contains('ep-row'))) {
        el.setAttribute('tabindex', '0');
      }
      if (isVisible(el)) out.push(el);
    }
    return out;
  }

  function moveFocus(dir) {
    var scope = activeScope();
    var items = focusables(scope);
    if (!items.length) return;
    var cur = document.activeElement;
    if (!cur || !scope.contains(cur) || !isVisible(cur)) {
      items[0].focus();
      items[0].scrollIntoView({ block: 'nearest', inline: 'nearest' });
      return;
    }
    var cr = cur.getBoundingClientRect();
    var cx = cr.left + cr.width / 2;
    var cy = cr.top + cr.height / 2;
    var best = null;
    var bestScore = Infinity;

    for (var i = 0; i < items.length; i++) {
      var cand = items[i];
      if (cand === cur) continue;
      var r = cand.getBoundingClientRect();
      var x = r.left + r.width / 2;
      var y = r.top + r.height / 2;
      var dx = x - cx;
      var dy = y - cy;
      if (dir === 'left' && dx >= -6) continue;
      if (dir === 'right' && dx <= 6) continue;
      if (dir === 'up' && dy >= -6) continue;
      if (dir === 'down' && dy <= 6) continue;

      var primary = (dir === 'left' || dir === 'right') ? Math.abs(dx) : Math.abs(dy);
      var secondary = (dir === 'left' || dir === 'right') ? Math.abs(dy) : Math.abs(dx);
      var score = primary + secondary * 2.4;
      if (score < bestScore) {
        bestScore = score;
        best = cand;
      }
    }
    if (best) {
      best.focus({ preventScroll: true });
      best.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    }
  }

  // Ensure poster cards & episode rows added dynamically stay D-pad focusable
  var obs = new MutationObserver(function () {
    var els = document.querySelectorAll('.card:not([tabindex]), .ep-row:not([tabindex])');
    for (var i = 0; i < els.length; i++) {
      els[i].setAttribute('tabindex', '0');
    }
  });
  obs.observe(document.body, { childList: true, subtree: true });

  document.addEventListener('keydown', function (e) {
    var player = document.getElementById('player-overlay');
    var video = document.getElementById('internal-video');
    if (player && !player.classList.contains('hidden') && video) {
      if (e.key === 'MediaPlayPause' || (e.key === 'Enter' && document.activeElement === video)) {
        if (video.paused) video.play(); else video.pause();
        e.preventDefault();
        return;
      }
      if (e.key === 'ArrowRight' && document.activeElement === video) {
        video.currentTime = Math.min(video.duration || 1e9, video.currentTime + 15);
        e.preventDefault();
        return;
      }
      if (e.key === 'ArrowLeft' && document.activeElement === video) {
        video.currentTime = Math.max(0, video.currentTime - 15);
        e.preventDefault();
        return;
      }
    }

    var tag = (document.activeElement && document.activeElement.tagName || '').toLowerCase();
    var isInput = tag === 'input' || tag === 'textarea';
    var isSelect = tag === 'select';

    if (e.key === 'ArrowUp' && !isSelect) {
      if (isInput) document.activeElement.blur();
      moveFocus('up');
      e.preventDefault();
    } else if (e.key === 'ArrowDown' && !isSelect) {
      if (isInput) document.activeElement.blur();
      moveFocus('down');
      e.preventDefault();
    } else if (e.key === 'ArrowLeft' && !isInput && !isSelect) {
      moveFocus('left');
      e.preventDefault();
    } else if (e.key === 'ArrowRight' && !isInput && !isSelect) {
      moveFocus('right');
      e.preventDefault();
    } else if (e.key === 'Enter' && document.activeElement &&
        (document.activeElement.classList.contains('card') || document.activeElement.classList.contains('ep-row'))) {
      document.activeElement.click();
      e.preventDefault();
    } else if (e.key === 'Escape') {
      window.__popcornBack();
      e.preventDefault();
    }
  });

  // Invoked by Android hardware Back button / TV remote Back
  window.__popcornBack = function () {
    var player = document.getElementById('player-overlay');
    if (player && !player.classList.contains('hidden')) {
      var closeP = document.getElementById('player-close');
      if (closeP) closeP.click();
      return true;
    }
    var settings = document.getElementById('settings-modal');
    if (settings && !settings.classList.contains('hidden')) {
      var closeS = document.getElementById('settings-close');
      if (closeS) closeS.click();
      return true;
    }
    var detail = document.getElementById('detail-modal');
    if (detail && !detail.classList.contains('hidden')) {
      var closeD = document.getElementById('detail-close');
      if (closeD) closeD.click();
      return true;
    }
    var activeTab = document.querySelector('.tab.active');
    if (activeTab && activeTab.getAttribute('data-tab') !== 'movies') {
      var moviesTab = document.querySelector('.tab[data-tab="movies"]');
      if (moviesTab) moviesTab.click();
      return true;
    }
    return false;
  };
})();
