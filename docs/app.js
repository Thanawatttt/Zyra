(function () {
  const prefersReduced = window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;

  // Navbar scroll elevation & reading progress bar
  const nav = document.querySelector('.nav');
  const progressBar = document.getElementById('read-progress');
  window.addEventListener('scroll', () => {
    const y = window.scrollY;
    if (nav) nav.classList.toggle('scrolled', y > 18);
    if (progressBar) {
      const h = document.documentElement.scrollHeight - window.innerHeight;
      progressBar.style.width = h > 0 ? `${Math.min(100, (y / h) * 100)}%` : '0%';
    }
  }, { passive: true });

  // Copy buttons
  document.querySelectorAll('[data-copy]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      const targetId = btn.getAttribute('data-copy');
      const el = targetId ? document.getElementById(targetId) : null;
      const text = el ? el.textContent.trim() : btn.getAttribute('data-copy-text') || '';
      if (!text) return;
      try {
        await navigator.clipboard.writeText(text);
        const prev = btn.textContent;
        btn.textContent = 'Copied ✓';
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

  // Hero rotating word
  const rotator = document.getElementById('hero-rotator');
  if (rotator && !prefersReduced) {
    const words = ['revision-safe', 'multimodal', 'local-first', 'lightning-fast'];
    let idx = 0;
    setInterval(() => {
      rotator.classList.add('swapping');
      setTimeout(() => {
        idx = (idx + 1) % words.length;
        rotator.textContent = words[idx];
        rotator.classList.remove('swapping');
      }, 280);
    }, 2800);
  }

  // Hero subtle particle constellation canvas
  const canvas = document.getElementById('hero-canvas');
  if (canvas && !prefersReduced) {
    const ctx = canvas.getContext('2d');
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    let w = 0, h = 0;
    const mouse = { x: -999, y: -999 };
    const count = 48;
    const particles = [];

    function resize() {
      const rect = canvas.parentElement.getBoundingClientRect();
      w = rect.width;
      h = rect.height;
      canvas.width = Math.max(1, Math.floor(w * dpr));
      canvas.height = Math.max(1, Math.floor(h * dpr));
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    }

    resize();
    for (let i = 0; i < count; i++) {
      particles.push({
        x: Math.random() * w,
        y: Math.random() * h,
        vx: (Math.random() - 0.5) * 0.28,
        vy: (Math.random() - 0.5) * 0.24,
        r: Math.random() * 1.6 + 0.7,
      });
    }

    window.addEventListener('resize', resize);
    canvas.parentElement.addEventListener('pointermove', (e) => {
      const rect = canvas.getBoundingClientRect();
      mouse.x = e.clientX - rect.left;
      mouse.y = e.clientY - rect.top;
    });
    canvas.parentElement.addEventListener('pointerleave', () => {
      mouse.x = -999;
      mouse.y = -999;
    });

    function tick() {
      ctx.clearRect(0, 0, w, h);
      for (let i = 0; i < count; i++) {
        const p = particles[i];
        p.x += p.vx;
        p.y += p.vy;
        if (p.x < 0 || p.x > w) p.vx *= -1;
        if (p.y < 0 || p.y > h) p.vy *= -1;

        ctx.beginPath();
        ctx.arc(p.x, p.y, p.r, 0, Math.PI * 2);
        ctx.fillStyle = 'rgba(125, 211, 252, 0.52)';
        ctx.fill();

        for (let j = i + 1; j < count; j++) {
          const q = particles[j];
          const dx = p.x - q.x;
          const dy = p.y - q.y;
          const dist = Math.hypot(dx, dy);
          if (dist < 120) {
            ctx.beginPath();
            ctx.moveTo(p.x, p.y);
            ctx.lineTo(q.x, q.y);
            ctx.strokeStyle = `rgba(96, 165, 250, ${(1 - dist / 120) * 0.16})`;
            ctx.lineWidth = 0.8;
            ctx.stroke();
          }
        }

        const mdx = p.x - mouse.x;
        const mdy = p.y - mouse.y;
        const mdist = Math.hypot(mdx, mdy);
        if (mdist < 150) {
          ctx.beginPath();
          ctx.moveTo(p.x, p.y);
          ctx.lineTo(mouse.x, mouse.y);
          ctx.strokeStyle = `rgba(103, 232, 249, ${(1 - mdist / 150) * 0.34})`;
          ctx.lineWidth = 1;
          ctx.stroke();
        }
      }
      requestAnimationFrame(tick);
    }
    requestAnimationFrame(tick);
  }

  // Installer tab switcher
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

  // TUI Showcase tabs + rotating Braille arc + live Mode switcher + subtle 3D tilt
  const tuiTabs = document.querySelectorAll('[data-tui-tab]');
  const tuiPanes = document.querySelectorAll('[data-tui-pane]');
  tuiTabs.forEach((tab) => {
    tab.addEventListener('click', () => {
      const key = tab.getAttribute('data-tui-tab');
      tuiTabs.forEach((t) => t.classList.toggle('active', t === tab));
      tuiPanes.forEach((p) => {
        const active = p.getAttribute('data-tui-pane') === key;
        p.classList.remove('active');
        if (active) {
          void p.offsetWidth; // restart stagger animations
          p.classList.add('active');
        }
      });
    });
  });

  const arcEl = document.getElementById('tui-arc');
  if (arcEl && !prefersReduced) {
    const frames = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
    let fi = 0;
    setInterval(() => {
      fi = (fi + 1) % frames.length;
      arcEl.textContent = frames[fi];
    }, 95);
  }

  const modeBtns = document.querySelectorAll('[data-mode-color]');
  const tuiScreen = document.querySelector('.tui-screen');
  modeBtns.forEach((btn) => {
    btn.addEventListener('click', () => {
      const color = btn.getAttribute('data-mode-color');
      modeBtns.forEach((b) => b.classList.toggle('active', b === btn));
      if (tuiScreen && color) {
        tuiScreen.style.setProperty('--mode-color', color);
      }
    });
  });

  const tiltEl = document.getElementById('tui-tilt');
  if (tiltEl && !prefersReduced) {
    const section = tiltEl.closest('.preview-section');
    if (section) {
      section.addEventListener('pointermove', (e) => {
        const rect = tiltEl.getBoundingClientRect();
        const px = (e.clientX - rect.left) / rect.width - 0.5;
        const py = (e.clientY - rect.top) / rect.height - 0.5;
        const rx = Math.max(-4, Math.min(4, -py * 6));
        const ry = Math.max(-5, Math.min(5, px * 7));
        tiltEl.style.transform = `rotateX(${rx}deg) rotateY(${ry}deg)`;
      });
      section.addEventListener('pointerleave', () => {
        tiltEl.style.transform = 'rotateX(0deg) rotateY(0deg)';
      });
    }
  }

  // Bento card radial spotlight tracking
  document.querySelectorAll('.card').forEach((card) => {
    card.addEventListener('pointermove', (e) => {
      const rect = card.getBoundingClientRect();
      card.style.setProperty('--mx', `${e.clientX - rect.left}px`);
      card.style.setProperty('--my', `${e.clientY - rect.top}px`);
    });
  });

  // Scroll-reveal + count-up stats + benchmark bar animation
  if ('IntersectionObserver' in window && !prefersReduced) {
    const revealObs = new IntersectionObserver(
      (entries) => {
        entries.forEach((entry) => {
          if (entry.isIntersecting) {
            entry.target.classList.add('visible');
            revealObs.unobserve(entry.target);
          }
        });
      },
      { threshold: 0.12 }
    );
    document.querySelectorAll('.reveal').forEach((el) => revealObs.observe(el));

    const benchPanel = document.getElementById('bench-panel');
    if (benchPanel) {
      const benchObs = new IntersectionObserver(
        (entries) => {
          entries.forEach((entry) => {
            if (entry.isIntersecting) {
              benchPanel.classList.add('animated');
              benchObs.unobserve(benchPanel);
            }
          });
        },
        { threshold: 0.2 }
      );
      benchObs.observe(benchPanel);
    }

    const statNums = document.querySelectorAll('[data-count]');
    if (statNums.length) {
      const statObs = new IntersectionObserver(
        (entries) => {
          entries.forEach((entry) => {
            if (!entry.isIntersecting) return;
            const el = entry.target;
            const target = parseFloat(el.getAttribute('data-count'));
            const decimals = parseInt(el.getAttribute('data-decimals') || '0', 10);
            const suffix = el.getAttribute('data-suffix') || '';
            const start = performance.now();
            const dur = 1100;
            function step(now) {
              const p = Math.min(1, (now - start) / dur);
              const eased = 1 - Math.pow(1 - p, 3);
              el.textContent = `${(target * eased).toFixed(decimals)}${suffix}`;
              if (p < 1) requestAnimationFrame(step);
            }
            requestAnimationFrame(step);
            statObs.unobserve(el);
          });
        },
        { threshold: 0.5 }
      );
      statNums.forEach((el) => statObs.observe(el));
    }
  } else {
    document.querySelectorAll('.reveal').forEach((el) => el.classList.add('visible'));
    const benchPanel = document.getElementById('bench-panel');
    if (benchPanel) benchPanel.classList.add('animated');
  }

  // Benchmark category filter
  const filterBtns = document.querySelectorAll('[data-bench-filter]');
  const benchRows = document.querySelectorAll('[data-bench-cat]');
  filterBtns.forEach((btn) => {
    btn.addEventListener('click', () => {
      const cat = btn.getAttribute('data-bench-filter');
      filterBtns.forEach((b) => b.classList.toggle('active', b === btn));
      benchRows.forEach((row) => {
        const show = cat === 'all' || row.getAttribute('data-bench-cat') === cat;
        row.classList.toggle('hidden', !show);
      });
    });
  });

  // Live docs search + count + scroll-spy
  const searchInput = document.getElementById('docs-search');
  const searchCount = document.getElementById('search-count');
  if (searchInput) {
    const sections = Array.from(document.querySelectorAll('.doc-section'));
    const navLinks = Array.from(document.querySelectorAll('.sidebar-nav a'));
    searchInput.addEventListener('input', () => {
      const q = searchInput.value.trim().toLowerCase();
      let matches = 0;
      sections.forEach((sec) => {
        const ok = !q || sec.textContent.toLowerCase().includes(q);
        sec.classList.toggle('hidden', !ok);
        if (ok) matches++;
        const link = navLinks.find((a) => a.getAttribute('href') === `#${sec.id}`);
        if (link) link.classList.toggle('hidden', !ok);
      });
      if (searchCount) {
        searchCount.textContent = q ? `${matches} matching section${matches === 1 ? '' : 's'}` : '';
      }
    });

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
