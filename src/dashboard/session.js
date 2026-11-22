(function () {
  if (!/^\/dashboard(?:\/|$)/.test(window.location.pathname)) return;
  let checking = false;
  async function checkSession() {
    if (checking || document.hidden) return;
    checking = true;
    try {
      const response = await fetch('/api/auth/session', { cache: 'no-store' });
      if (response.status === 401) window.location.replace('/login');
    } catch (_) {
      // Offline is not logout. Retry on the next check.
    } finally {
      checking = false;
    }
  }
  window.addEventListener('focus', checkSession);
  window.addEventListener('pageshow', checkSession);
  document.addEventListener('visibilitychange', checkSession);
  setInterval(checkSession, 15000);
  checkSession();
})();
