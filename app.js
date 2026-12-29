(function () {
  const prefersReduced =
    window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;

  // ===== 1. Animated Code-Drawn Pixel Gradient Z Emblem =====
  const Z_GRID = [
    '11111111111',
    '11111111111',
    '00000001110',
    '00000011100',
    '00000111000',
    '00001110000',
    '00011100000',
    '00111000000',
    '01110000000',
    '11111111111',
    '11111111111',
  ];

  const Z_STOPS = [
    [103, 232, 249], // cyan #67e8f9
    [96, 165, 250],  // blue #60a5fa
    [129, 140, 248], // indigo #818cf8
    [192, 132, 252], // violet #c084fc
  ];

  function lerpColor(t) {
    const s = Math.max(0, Math.min(1, t)) * (Z_STOPS.length - 1);
    const i = Math.min(Z_STOPS.length - 2, Math.floor(s));
    const f = s - i;
    const r = Math.round(Z_STOPS[i][0] + (Z_STOPS[i + 1][0] - Z_STOPS[i][0]) * f);
    const g = Math.round(Z_STOPS[i][1] + (Z_STOPS[i + 1][1] - Z_STOPS[i][1]) * f);
    const b = Math.round(Z_STOPS[i][2] + (Z_STOPS[i + 1][2] - Z_STOPS[i][2]) * f);
    return `rgb(${r}, ${g}, ${b})`;
  }

  function roundRect(ctx, x, y, w, h, r) {
    ctx.beginPath();
    ctx.moveTo(x + r, y);
    ctx.arcTo(x + w, y, x + w, y + h, r);
    ctx.arcTo(x + w, y + h, x, y + h, r);
    ctx.arcTo(x, y + h, x, y, r);
    ctx.arcTo(x, y, x + w, y, r);
    ctx.closePath();
  }

  const pixelZ = document.getElementById('hero-pixel-z');
  if (pixelZ) {
    const ctx = pixelZ.getContext('2d');
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const size = 72;
    pixelZ.width = size * dpr;
    pixelZ.height = size * dpr;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    const n = Z_GRID.length;
    const cell = (size - 8) / n;
    const gap = 1.1;
    const pixels = [];
    for (let y = 0; y < n; y++) {
      for (let x = 0; x < n; x++) {
        if (Z_GRID[y][x] === '1') {
          pixels.push({ x, y, diag: (x + y) / ((n - 1) * 2) });
        }
      }
    }
    let startTime = performance.now();
    let hoverWave = -10;
    const emblem = pixelZ.closest('.hero-emblem');
    if (emblem) {
      emblem.addEventListener('pointerenter', () => {
        hoverWave = 0;
      });
      emblem.addEventListener('click', () => {
        startTime = performance.now();
        hoverWave = 0;
      });
    }

    function drawPixelZ(now) {
      ctx.clearRect(0, 0, size, size);
      const elapsed = (now - startTime) / 1000;
      if (hoverWave >= 0) {
        hoverWave += 0.04;
        if (hoverWave > 2.2) hoverWave = -10;
      }

      for (const p of pixels) {
        const reveal = prefersReduced ? 1 : Math.max(0, Math.min(1, (elapsed - p.diag * 0.72) / 0.28));
        if (reveal <= 0) continue;

        const shift = prefersReduced ? 0 : Math.sin(now * 0.0022 - p.diag * 3.8) * 0.12;
        const pulse =
          hoverWave >= 0 ? Math.max(0, 1 - Math.abs(p.diag * 1.4 - hoverWave) * 3.2) : 0;
        const col = lerpColor((p.diag + shift + 1) % 1);
        const s = (cell - gap) * (0.4 + 0.6 * reveal) * (1 + pulse * 0.22);
        const cx = 4 + p.x * cell + cell / 2;
        const cy = 4 + p.y * cell + cell / 2;

        ctx.save();
        ctx.globalAlpha = reveal;
        ctx.shadowColor = col;
        ctx.shadowBlur = pulse > 0.1 ? 10 : 5;
        ctx.fillStyle = col;
        roundRect(ctx, cx - s / 2, cy - s / 2, s, s, 1.4);
        ctx.fill();

        ctx.shadowBlur = 0;
        ctx.fillStyle = 'rgba(255,255,255,0.34)';
        roundRect(ctx, cx - s / 2 + 0.6, cy - s / 2 + 0.5, Math.max(0, s - 1.2), 1.1, 0.5);
        ctx.fill();
        ctx.restore();
      }
      if (!prefersReduced) requestAnimationFrame(drawPixelZ);
    }
    requestAnimationFrame(drawPixelZ);
  }

  // ===== 2. Full-Viewport Animated Pixel-Spark Background Canvas =====
  const bgCanvas = document.getElementById('bg-canvas');
  if (bgCanvas && !prefersReduced) {
    const ctx = bgCanvas.getContext('2d');
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    let w = 0;
    let h = 0;
    const mouse = { x: -999, y: -999 };
    const count = 42;
    const sparks = [];

    function resizeBg() {
      w = window.innerWidth;
      h = window.innerHeight;
      bgCanvas.width = Math.max(1, Math.floor(w * dpr));
      bgCanvas.height = Math.max(1, Math.floor(h * dpr));
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    }

    resizeBg();
    for (let i = 0; i < count; i++) {
      const size = Math.random() * 4 + 2.2;
      sparks.push({
        x: Math.random() * w,
        y: Math.random() * h,
        vx: (Math.random() - 0.5) * 0.25,
        vy: -Math.random() * 0.35 - 0.08,
        size,
        t: Math.random(),
        phase: Math.random() * Math.PI * 2,
      });
    }

    window.addEventListener('resize', resizeBg);
    window.addEventListener(
      'pointermove',
      (e) => {
        mouse.x = e.clientX;
        mouse.y = e.clientY;
      },
      { passive: true }
    );

    function drawBg(now) {
      ctx.clearRect(0, 0, w, h);

      // Subtle glowing pixel particles drifting upward
      for (let i = 0; i < count; i++) {
        const p = sparks[i];
        p.x += p.vx;
        p.y += p.vy;
        if (p.y < -12) {
          p.y = h + 12;
          p.x = Math.random() * w;
        }
        if (p.x < -12) p.x = w + 12;
        if (p.x > w + 12) p.x = -12;

        const twinkle = 0.28 + 0.42 * (0.5 + 0.5 * Math.sin(now * 0.0018 + p.phase));
        const col = lerpColor(p.t);
        const dx = p.x - mouse.x;
        const dy = p.y - mouse.y;
        const dist = Math.hypot(dx, dy);

        if (dist < 170) {
          ctx.beginPath();
          ctx.moveTo(p.x, p.y);
          ctx.lineTo(mouse.x, mouse.y);
          ctx.strokeStyle = `rgba(103, 232, 249, ${(1 - dist / 170) * 0.22})`;
          ctx.lineWidth = 0.8;
          ctx.stroke();
        }

        ctx.save();
        ctx.globalAlpha = twinkle;
        ctx.fillStyle = col;
        roundRect(ctx, p.x - p.size / 2, p.y - p.size / 2, p.size, p.size, 1);
        ctx.fill();
        ctx.restore();
      }

      // Connect nearby floating pixels delicately
      for (let i = 0; i < count; i++) {
        for (let j = i + 1; j < count; j++) {
          const a = sparks[i];
          const b = sparks[j];
          const dist = Math.hypot(a.x - b.x, a.y - b.y);
          if (dist < 115) {
            ctx.beginPath();
            ctx.moveTo(a.x, a.y);
            ctx.lineTo(b.x, b.y);
            ctx.strokeStyle = `rgba(96, 165, 250, ${(1 - dist / 115) * 0.1})`;
            ctx.lineWidth = 0.7;
            ctx.stroke();
          }
        }
      }
      requestAnimationFrame(drawBg);
    }
    requestAnimationFrame(drawBg);
  }

  // ===== 3. Floating Navbar Scroll State & Reading Progress =====
  const nav = document.querySelector('.nav');
  const progressBar = document.getElementById('read-progress');
  window.addEventListener(
    'scroll',
    () => {
      const y = window.scrollY;
      if (nav) nav.classList.toggle('scrolled', y > 24);
      if (progressBar) {
        const h = document.documentElement.scrollHeight - window.innerHeight;
        progressBar.style.width = h > 0 ? `${Math.min(100, (y / h) * 100)}%` : '0%';
      }
    },
    { passive: true }
  );

  // ===== 4. Copy Buttons =====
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

  // ===== 5. Hero Word Rotator =====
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

  // ===== 6. Installer Tabs =====
  const installTabs = document.querySelectorAll('[data-install-tab]');
  const installCmdEl = document.getElementById('install-command');
  const installCommands = {
    linux:
      'curl -fsSL https://raw.githubusercontent.com/Thanawatttt/Zyra/main/scripts/install-release.sh | bash',
    windows:
      'irm https://raw.githubusercontent.com/Thanawatttt/Zyra/main/scripts/install-release.ps1 | iex',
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

  // ===== 7. Interactive TUI Showcase =====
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
          void p.offsetWidth;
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
      if (tuiScreen && color) tuiScreen.style.setProperty('--mode-color', color);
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
        const rx = Math.max(-3.5, Math.min(3.5, -py * 5.5));
        const ry = Math.max(-4.5, Math.min(4.5, px * 6.5));
        tiltEl.style.transform = `rotateX(${rx}deg) rotateY(${ry}deg)`;
      });
      section.addEventListener('pointerleave', () => {
        tiltEl.style.transform = 'rotateX(0deg) rotateY(0deg)';
      });
    }
  }

  // ===== 8. Spotlight Bento Cards =====
  document.querySelectorAll('.card').forEach((card) => {
    card.addEventListener('pointermove', (e) => {
      const rect = card.getBoundingClientRect();
      card.style.setProperty('--mx', `${e.clientX - rect.left}px`);
      card.style.setProperty('--my', `${e.clientY - rect.top}px`);
    });
  });

  // ===== 9. Scroll Reveal, Count-Up Stats & Benchmark Bars =====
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

  // ===== 10. Benchmark Filter Tabs =====
  const filterBtns = document.querySelectorAll('[data-bench-filter]');
  const benchRows = document.querySelectorAll('[data-bench-cat]');
  filterBtns.forEach((btn) => {
    btn.addEventListener('click', () => {
      const cat = btn.getAttribute('data-bench-filter');
      filterBtns.forEach((b) => b.classList.toggle('active', b === btn));
      benchRows.forEach((row) => {
        row.classList.toggle('hidden', cat !== 'all' && row.getAttribute('data-bench-cat') !== cat);
      });
    });
  });

  // ===== 11. Docs Live Search & Scroll-Spy =====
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
