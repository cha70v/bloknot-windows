// Подключается оболочкой Tauri только в главном окне Windows.
(() => {
  if (window.top !== window || location.protocol === 'about:') return;
  const command = (action) => location.assign(`https://bloknot-window.invalid/${action}`);

  function mount() {
    const host = document.createElement('div');
    host.id = 'bloknot-desktop-titlebar';
    const root = host.attachShadow({ mode: 'open' });
    const style = document.createElement('style');
    style.textContent = `
      :host { position: fixed; inset: 0 0 auto; height: 32px; z-index: 10000;
        display: block; background: var(--chrome, var(--bg, #f7f7f5)); color: var(--ink, #37352f);
        font: 13px/1 var(--font-ui, "Segoe UI", sans-serif); }
      .bar { display: flex; height: 100%; align-items: stretch; user-select: none; }
      button { font: inherit; color: inherit; border: 0; background: transparent;
        padding: 0 10px; height: 100%; cursor: default; }
      button:hover, button[aria-expanded=true], :host([data-maximize-hover]) .maximize { background: var(--hover, #8882); }
      button:focus-visible { outline: 2px solid var(--accent, #2383e2); outline-offset: -2px; }
      .drag { flex: 1; app-region: drag; }
      .window { width: 46px; padding: 0; flex: none; display: grid; place-items: center; }
      .close:hover { background: #c42b1c; color: white; }
      svg { width: 12px; height: 12px; fill: none; stroke: currentColor; }
      :host(:not([data-menus-ready])) .menu-button { display: none; }
    `;
    const layout = document.createElement('style');
    layout.textContent = `
      html { --desktop-titlebar-height: 32px; }
      body { box-sizing: border-box; margin-top: 32px; height: calc(100dvh - 32px); }
      #app > .shell, #app > .shell > .sidebar, #app .boot, #app .boot-error { height: calc(100dvh - 32px); min-height: 0; }
      #app .login { min-height: calc(100dvh - 32px); }
      #app > .shell > .main { height: calc(100dvh - 32px); }
      @media (min-width: 900px) { #app > .shell > .main { height: calc(100dvh - 48px); } }
      @media (max-width: 899px) { #app > .shell > .sidebar { top: 32px; } }
    `;
    document.head.append(layout);
    const bar = document.createElement('div');
    bar.className = 'bar';
    bar.setAttribute('role', 'group');
    bar.setAttribute('aria-label', 'Панель окна Блокнота');
    root.append(style, bar);
    const button = (label, cls) => {
      const node = document.createElement('button');
      node.type = 'button';
      node.className = cls;
      node.title = label;
      node.setAttribute('aria-label', label);
      bar.append(node);
      return node;
    };
    for (const label of ['Файл', 'Правка', 'Вид']) {
      const node = button(label, 'menu-button');
      node.textContent = label;
      node.setAttribute('aria-haspopup', 'menu');
      node.setAttribute('aria-expanded', 'false');
      node.addEventListener('pointerdown', (event) => event.preventDefault());
      node.addEventListener('click', () => {
        window.dispatchEvent(new CustomEvent('tetrad:window-menu', { detail: { label, anchor: node } }));
      });
    }
    const drag = document.createElement('div');
    drag.className = 'drag';
    drag.addEventListener('mousedown', (event) => {
      if (event.button !== 0) return;
      event.preventDefault();
      command(event.detail === 2 ? 'maximize' : 'drag');
    });
    bar.append(drag);
    const glyph = (path) => `<svg viewBox="0 0 12 12" aria-hidden="true"><path d="${path}"/></svg>`;
    const control = (label, action, path) => {
      const node = button(label, `window ${action}`);
      node.innerHTML = glyph(path);
      node.addEventListener('click', () => command(action));
      return node;
    };
    control('Свернуть', 'minimize', 'M1 6h10');
    const maximize = control('Развернуть', 'maximize', 'M1.5 1.5h9v9h-9z');
    control('Закрыть', 'close', 'M1 1l10 10M11 1L1 11');
    window.addEventListener('tetrad:window-maximized', ({ detail }) => {
      const label = detail ? 'Восстановить' : 'Развернуть';
      if (maximize.title === label) return;
      maximize.title = label;
      maximize.setAttribute('aria-label', maximize.title);
      maximize.innerHTML = glyph(detail ? 'M4 1.5h6.5V8M1.5 4h6.5v6.5H1.5z' : 'M1.5 1.5h9v9h-9z');
    });
    window.addEventListener('tetrad:window-menu-ready', () => { host.dataset.menusReady = ''; });
    document.body.prepend(host);
    window.dispatchEvent(new Event('tetrad:window-titlebar-ready'));
    window.addEventListener('tetrad:window-open-new', () => command('new'));
    if (document.readyState === 'complete') command('status');
    else window.addEventListener('load', () => command('status'), { once: true });
  }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', mount, { once: true });
  else mount();
})();
