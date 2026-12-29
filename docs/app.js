(function () {
  const prefersReduced =
    window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;

  // 1. Pixel-Art Gradient Z Logo (drawn via code)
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
  const STOPS = [
    [103, 232, 249], // cyan
    [96, 165, 250],  // blue
    [129, 140, 248], // indigo
    [192, 132, 252], // violet
  ];

  function lerpColor(t) {
    const s = Math.max(0, Math.min(1, t)) * (STOPS.length - 1);
    const i = Math.min(STOPS.length - 2, Math.floor(s));
    const f = s - i;
    const r = Math.round(STOPS[i][0] + (STOPS[i + 1][0] - STOPS[i][0]) * f);
    const g = Math.round(STOPS[i][1] + (STOPS[i + 1][1] - STOPS[i][1]) * f);
    const b = Math.round(STOPS[i][2] + (STOPS[i + 1][2] - STOPS[i][2]) * f);
    return `rgb(${r},${g},${b})`;
  }

  function drawPixelZCanvas(canvas) {
    if (!canvas) return;
    const ctx = canvas.getContext('2d');
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const size = 84;
    canvas.width = size * dpr;
    canvas.height = size * dpr;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    const n = Z_GRID.length;
    const cell = (size - 8) / n;
    const gap = 1.2;
    const pixels = [];
    for (let y = 0; y < n; y++) {
      for (let x = 0; x < n; x++) {
        if (Z_GRID[y][x] === '1') {
          pixels.push({ x, y, diag: (x + y) / ((n - 1) * 2) });
        }
      }
    }

    let start = performance.now();
    let wave = -10;
    const box = canvas.closest('.pixel-z-box');
    if (box) {
      box.addEventListener('pointerenter', () => { wave = 0; });
      box.addEventListener('click', () => { start = performance.now(); wave = 0; });
    }

    function frame(now) {
      ctx.clearRect(0, 0, size, size);
      const elapsed = (now - start) / 1000;
      if (wave >= 0) {
        wave += 0.045;
        if (wave > 2.2) wave = -10;
      }
      for (const p of pixels) {
        const rev = prefersReduced ? 1 : Math.max(0, Math.min(1, (elapsed - p.diag * 0.65) / 0.25));
        if (rev <= 0) continue;
        const shift = prefersReduced ? 0 : Math.sin(now * 0.002 - p.diag * 3.2) * 0.1;
        const pulse = wave >= 0 ? Math.max(0, 1 - Math.abs(p.diag * 1.4 - wave) * 3.0) : 0;
        const col = lerpColor((p.diag + shift + 1) % 1);
        const s = (cell - gap) * (0.45 + 0.55 * rev) * (1 + pulse * 0.18);
        const cx = 4 + p.x * cell + cell / 2;
        const cy = 4 + p.y * cell + cell / 2;
        ctx.save();
        ctx.globalAlpha = rev;
        ctx.shadowColor = col;
        ctx.shadowBlur = pulse > 0.1 ? 10 : 4;
        ctx.fillStyle = col;
        ctx.fillRect(cx - s / 2, cy - s / 2, s, s);
        ctx.restore();
      }
      if (!prefersReduced) requestAnimationFrame(frame);
    }
    requestAnimationFrame(frame);
  }

  drawPixelZCanvas(document.getElementById('hero-pixel-z'));

  // 2. Subtle Falling Terminal Matrix Pixels Background
  const termCanvas = document.getElementById('term-canvas');
  if (termCanvas && !prefersReduced) {
    const ctx = termCanvas.getContext('2d');
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    let w = 0;
    let h = 0;
    const cols = [];

    function resize() {
      w = window.innerWidth;
      h = window.innerHeight;
      termCanvas.width = Math.max(1, Math.floor(w * dpr));
      termCanvas.height = Math.max(1, Math.floor(h * dpr));
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      cols.length = 0;
      const count = Math.min(28, Math.floor(w / 52));
      for (let i = 0; i < count; i++) {
        cols.push({
          x: (i + 0.5) * (w / count),
          y: Math.random() * h,
          speed: 0.25 + Math.random() * 0.55,
          t: Math.random(),
          glyph: ['0', '1', '·', '+', '│', '─'][Math.floor(Math.random() * 6)],
        });
      }
    }
    resize();
    window.addEventListener('resize', resize);

    function tick() {
      ctx.clearRect(0, 0, w, h);
      ctx.font = '12px monospace';
      for (const c of cols) {
        c.y += c.speed;
        if (c.y > h + 20) {
          c.y = -20;
          c.t = Math.random();
        }
        ctx.fillStyle = lerpColor(c.t);
        ctx.globalAlpha = 0.22;
        ctx.fillText(c.glyph, c.x, c.y);
      }
      ctx.globalAlpha = 1;
      requestAnimationFrame(tick);
    }
    requestAnimationFrame(tick);
  }

  // 3. Navbar scroll state & reading progress
  const nav = document.querySelector('.nav');
  const progress = document.getElementById('read-progress');
  window.addEventListener(
    'scroll',
    () => {
      const y = window.scrollY;
      if (nav) nav.classList.toggle('scrolled', y > 20);
      if (progress) {
        const h = document.documentElement.scrollHeight - window.innerHeight;
        progress.style.width = h > 0 ? `${Math.min(100, (y / h) * 100)}%` : '0%';
      }
    },
    { passive: true }
  );

  // 4. Copy buttons
  document.querySelectorAll('[data-copy]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      const id = btn.getAttribute('data-copy');
      const el = id ? document.getElementById(id) : null;
      const text = el ? el.textContent.trim() : '';
      if (!text) return;
      try {
        await navigator.clipboard.writeText(text);
        const old = btn.textContent;
        btn.textContent = '[copied]';
        btn.classList.add('copied');
        setTimeout(() => {
          btn.textContent = old;
          btn.classList.remove('copied');
        }, 1500);
      } catch (_) {
        btn.textContent = '[select]';
      }
    });
  });

  // 5. Install tabs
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

  // 6. Interactive Hero Terminal Shell
  const shellForm = document.getElementById('shell-form');
  const shellInput = document.getElementById('shell-input');
  const shellOut = document.getElementById('shell-output');
  const responses = {
    help: [
      'Available commands:',
      '  help      show this command list',
      '  features  summarize core capabilities',
      '  setup     how first-time setup works',
      '  attach    @ picker, /attach, /image info',
      '  search    brave / searxng / duckduckgo config',
      '  bench     show key release benchmark numbers',
      '  modes     list 5 permission modes',
      '  clear     clear terminal output',
    ].join('\n'),
    features:
      'setup (/setup) · @ file/image attach · background tasks + auto-wakeup · BLAKE3 Hashline edits · Smart Paste · Tree-sitter (11 langs) · LSP rename · MCP stdio · ACP JSON-RPC · SearXNG/DDG/Brave search · SQLite WAL checkpoints',
    setup:
      'First launch opens /setup automatically -> enter Base URL + API Key -> Ctrl+F fetch /models -> pick model -> Ctrl+S save (keys stored privately in credentials.env, never config.toml; leave key blank for Ollama).',
    attach:
      'Type @ to browse files/dirs off the UI thread, or run /attach <path> and /image <path>. Text files: max 512 KiB (redacted). Images: PNG/JPEG/WebP/GIF max 10 MiB (base64 multimodal).',
    search:
      '[web_search]\ntype = "searxng"   # or "duckduckgo" | "brave"\nbase_url = "http://127.0.0.1:8080"',
    bench:
      'warm --version: 14.88 ms │ traversal 1k: 5.41 ms │ search miss: 144.22 MiB/s │ Hashline edit: 11.35 µs │ patch: 10.20 µs │ base64 img: 443.26 MiB/s │ sqlite 300: 3.55 ms',
    modes:
      'Plan (orange, read-only) │ Ask (grey, prompt) │ Edit (green, auto-edit) │ Auto (blue, allowlist) │ YOLO (red, auto-approve)',
  };

  function runShellCmd(raw) {
    const cmd = raw.trim().toLowerCase();
    if (!shellOut || !cmd) return;
    if (cmd === 'clear') {
      shellOut.textContent = '';
      return;
    }
    const reply = responses[cmd] || `unknown command: ${cmd} (try: help)`;
    shellOut.textContent += (shellOut.textContent ? '\n\n' : '') + `$ ${cmd}\n${reply}`;
    shellOut.scrollTop = shellOut.scrollHeight;
  }

  if (shellForm && shellInput) {
    shellForm.addEventListener('submit', (e) => {
      e.preventDefault();
      runShellCmd(shellInput.value);
      shellInput.value = '';
    });
  }
  document.querySelectorAll('[data-run-cmd]').forEach((btn) => {
    btn.addEventListener('click', () => {
      runShellCmd(btn.getAttribute('data-run-cmd') || '');
    });
  });

  // 7. Interactive TUI Demo Tabs + Mode Switch + Spinner
  const tuiTabs = document.querySelectorAll('[data-tui-tab]');
  const tuiPanes = document.querySelectorAll('[data-tui-pane]');
  tuiTabs.forEach((tab) => {
    tab.addEventListener('click', () => {
      const k = tab.getAttribute('data-tui-tab');
      tuiTabs.forEach((t) => t.classList.toggle('active', t === tab));
      tuiPanes.forEach((p) => {
        const active = p.getAttribute('data-tui-pane') === k;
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
    let i = 0;
    setInterval(() => {
      i = (i + 1) % frames.length;
      arcEl.textContent = frames[i];
    }, 95);
  }

  const modeBtns = document.querySelectorAll('[data-mode-color]');
  const tuiScreen = document.getElementById('tui-screen');
  modeBtns.forEach((btn) => {
    btn.addEventListener('click', () => {
      const col = btn.getAttribute('data-mode-color');
      modeBtns.forEach((b) => b.classList.toggle('active', b === btn));
      if (tuiScreen && col) tuiScreen.style.setProperty('--mode-color', col);
    });
  });

  // 8. Benchmark Bar Animation & Filters
  const benchPane = document.getElementById('bench-pane');
  if (benchPane) {
    if ('IntersectionObserver' in window && !prefersReduced) {
      const obs = new IntersectionObserver(
        (entries) => {
          entries.forEach((e) => {
            if (e.isIntersecting) {
              benchPane.classList.add('animated');
              obs.unobserve(benchPane);
            }
          });
        },
        { threshold: 0.15 }
      );
      obs.observe(benchPane);
    } else {
      benchPane.classList.add('animated');
    }
  }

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

  // 9. Docs Search & Scroll-Spy
  const search = document.getElementById('docs-search');
  const countEl = document.getElementById('search-count');
  if (search) {
    const secs = Array.from(document.querySelectorAll('.doc-section'));
    const links = Array.from(document.querySelectorAll('.side-nav a'));
    search.addEventListener('input', () => {
      const q = search.value.trim().toLowerCase();
      let hits = 0;
      secs.forEach((sec) => {
        const ok = !q || sec.textContent.toLowerCase().includes(q);
        sec.classList.toggle('hidden', !ok);
        if (ok) hits++;
        const l = links.find((a) => a.getAttribute('href') === `#${sec.id}`);
        if (l) l.classList.toggle('hidden', !ok);
      });
      if (countEl) {
        countEl.textContent = q ? `${hits} matching section${hits === 1 ? '' : 's'}` : '';
      }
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
      secs.forEach((s) => obs.observe(s));
    }
  }
})();
