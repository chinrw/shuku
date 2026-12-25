(function (home, android) {
  var hOrigin = new URL(home).origin;
  var parts = location.hash.slice(1).split('&').filter(Boolean);
  var hit = parts.find(function (p) {
    return p.indexOf('_shuku_server=') === 0;
  });
  var sid = null;
  if (hit) {
    try {
      sid = decodeURIComponent(hit.slice(14)) || null;
    } catch (_) {
      sid = null;
    }
  }
  if (!sid) {
    sid = (history.state && history.state.__shukuServer) || null;
  }
  if (!sid && location.origin !== hOrigin) {
    try {
      sid = sessionStorage.getItem('shuku.serverId');
    } catch (_) {}
  }
  if (sid && location.origin !== hOrigin) {
    try {
      sessionStorage.setItem('shuku.serverId', sid);
    } catch (_) {}
    if (hit || !(history.state && history.state.__shukuServer === sid)) {
      var kept = parts
        .filter(function (p) {
          return p.indexOf('_shuku_server=') !== 0;
        })
        .join('&');
      var st =
        history.state && typeof history.state === 'object'
          ? Object.assign({}, history.state, { __shukuServer: sid })
          : { __shukuServer: sid };
      history.replaceState(
        st,
        '',
        location.pathname + location.search + (kept ? '#' + kept : '')
      );
    }
    var wrap = function (fn) {
      return function (s, t, u) {
        var n =
          s && typeof s === 'object'
            ? Object.assign({}, s, { __shukuServer: sid })
            : { __shukuServer: sid };
        return arguments.length > 2
          ? fn.call(history, n, t, u)
          : fn.call(history, n, t);
      };
    };
    history.pushState = wrap(history.pushState);
    history.replaceState = wrap(history.replaceState);
    home = home + '?server=' + encodeURIComponent(sid);
  }
  if (location.origin === hOrigin || sid) {
    window.shukuApp = Object.freeze({
      home: home,
      android: android,
      offline: android,
    });
  }
})
