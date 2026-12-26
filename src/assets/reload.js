(() => {
  let seen = null;
  const check = async () => {
    if (document.hidden) return;
    try {
      const now = await (await fetch('/_local/version', { cache: 'no-store' })).text();
      if (seen !== null && now !== seen) location.reload();
      seen = now;
    } catch {
      // The preview was stopped; carry on when it is back.
    }
  };
  setInterval(check, 1000);
  document.addEventListener('visibilitychange', check);
  check();
})();
