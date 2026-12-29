(function () {
  // Copy buttons for installers and code blocks
  document.querySelectorAll('[data-copy]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      const targetId = btn.getAttribute('data-copy');
      const el = targetId ? document.getElementById(targetId) : null;
      const text = el ? el.textContent.trim() : btn.getAttribute('data-copy-text') || '';
      if (!text) return;
      try {
        await navigator.clipboard.writeText(text);
        const prev = btn.textContent;
        btn.textContent = 'Copied';
        btn.classList.add('copied');
        setTimeout(() => {
          btn.textContent = prev;
          btn.classList.remove('copied');
        }, 1600);
      } catch (_) {
        btn.textContent = 'Select & copy';
      }
    });
  });

  // Installer tab switcher on landing page
  const installTabs = document.querySelectorAll('[data-install-tab]');
  const installCmdEl = document.getElementById('install-command');
  const installCommands = {
    linux: 'curl -fsSL https://raw.githubusercontent.com/Thanawatttt/Zyra/main/scripts/install-release.sh | bash',
    windows: 'irm https://raw.githubusercontent.com/Thanawatttt/Zyra/main/scripts/install-release.ps1 | iex',
    cargo: 'cargo build --release --locked',
  };
  installTabs.forEach((tab) => {
    tab.addEventListener('click', () => {
      const key = tab.getAttribute('data-install-tab');
      installTabs.forEach((t) => t.classList.toggle('active', t === tab));
      if (installCmdEl && installCommands[key]) {
        installCmdEl.textContent = installCommands[key];
      }
    });
  });

  // Interactive TUI preview tabs
  const tuiTabs = document.querySelectorAll('[data-tui-tab]');
  const tuiPanes = document.querySelectorAll('[data-tui-pane]');
  tuiTabs.forEach((tab) => {
    tab.addEventListener('click', () => {
      const key = tab.getAttribute('data-tui-tab');
      tuiTabs.forEach((t) => t.classList.toggle('active', t === tab));
      tuiPanes.forEach((p) => p.classList.toggle('active', p.getAttribute('data-tui-pane') === key));
    });
  });

  // Client-side live search on docs.html
  const searchInput = document.getElementById('docs-search');
  if (searchInput) {
    const sections = Array.from(document.querySelectorAll('.doc-section'));
    const navLinks = Array.from(document.querySelectorAll('.sidebar-nav a'));
    searchInput.addEventListener('input', () => {
      const q = searchInput.value.trim().toLowerCase();
      sections.forEach((sec) => {
        const match = !q || sec.textContent.toLowerCase().includes(q);
        sec.classList.toggle('hidden', !match);
        const link = navLinks.find((a) => a.getAttribute('href') === `#${sec.id}`);
        if (link) link.classList.toggle('hidden', !match);
      });
    });

    // Scroll-spy active sidebar link
    if ('IntersectionObserver' in window) {
      const observer = new IntersectionObserver(
        (entries) => {
          entries.forEach((entry) => {
            if (entry.isIntersecting) {
              navLinks.forEach((a) => {
                a.classList.toggle('active', a.getAttribute('href') === `#${entry.target.id}`);
              });
            }
          });
        },
        { rootMargin: '-18% 0px -70% 0px' }
      );
      sections.forEach((sec) => observer.observe(sec));
    }
  }
})();
