(function () {
  // Subtle navbar backdrop intensify on scroll
  const nav = document.querySelector('.nav');
  if (nav) {
    window.addEventListener(
      'scroll',
      () => nav.classList.toggle('scrolled', window.scrollY > 16),
      { passive: true }
    );
  }

  // Copy buttons
  document.querySelectorAll('[data-copy]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      const id = btn.getAttribute('data-copy');
      const el = id ? document.getElementById(id) : null;
      const text = el ? el.textContent.trim() : '';
      if (!text) return;
      try {
        await navigator.clipboard.writeText(text);
        const prev = btn.textContent;
        btn.textContent = 'Copied';
        btn.classList.add('copied');
        setTimeout(() => {
          btn.textContent = prev;
          btn.classList.remove('copied');
        }, 1500);
      } catch (_) {
        btn.textContent = 'Select';
      }
    });
  });

  // Install tabs
  const installTabs = document.querySelectorAll('[data-install-tab]');
  const installCmd = document.getElementById('install-command');
  const cmds = {
    linux:
      'curl -fsSL https://raw.githubusercontent.com/Thanawatttt/Zyra/main/scripts/install-release.sh | bash',
    windows:
      'irm https://raw.githubusercontent.com/Thanawatttt/Zyra/main/scripts/install-release.ps1 | iex',
    cargo: 'cargo build --release --locked',
  };
  installTabs.forEach((tab) => {
    tab.addEventListener('click', () => {
      const k = tab.getAttribute('data-install-tab');
      installTabs.forEach((t) => t.classList.toggle('active', t === tab));
      if (installCmd && cmds[k]) installCmd.textContent = cmds[k];
    });
  });

  // Terminal preview tabs
  const termTabs = document.querySelectorAll('[data-term-tab]');
  const termPanes = document.querySelectorAll('[data-term-pane]');
  termTabs.forEach((tab) => {
    tab.addEventListener('click', () => {
      const k = tab.getAttribute('data-term-tab');
      termTabs.forEach((t) => t.classList.toggle('active', t === tab));
      termPanes.forEach((p) => p.classList.toggle('active', p.getAttribute('data-term-pane') === k));
    });
  });

  // Docs search & active sidebar link
  const search = document.getElementById('docs-search');
  if (search) {
    const sections = Array.from(document.querySelectorAll('.doc-section'));
    const links = Array.from(document.querySelectorAll('.side-nav a'));
    search.addEventListener('input', () => {
      const q = search.value.trim().toLowerCase();
      sections.forEach((sec) => {
        const match = !q || sec.textContent.toLowerCase().includes(q);
        sec.classList.toggle('hidden', !match);
        const link = links.find((a) => a.getAttribute('href') === `#${sec.id}`);
        if (link) link.classList.toggle('hidden', !match);
      });
    });

    if ('IntersectionObserver' in window) {
      const obs = new IntersectionObserver(
        (entries) => {
          entries.forEach((e) => {
            if (e.isIntersecting) {
              links.forEach((a) => {
                a.classList.toggle('active', a.getAttribute('href') === `#${e.target.id}`);
              });
            }
          });
        },
        { rootMargin: '-18% 0px -70% 0px' }
      );
      sections.forEach((s) => obs.observe(s));
    }
  }
})();
