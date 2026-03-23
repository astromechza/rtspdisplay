// In Tauri v2, the JS API is available via the injected window.__TAURI__ global.
// No npm install or bundler needed for static HTML frontends.
const { listen } = window.__TAURI__.event;

const frameImg = document.getElementById('frame');
const overlay = document.getElementById('overlay');
const statusText = document.getElementById('status-text');

let hideTimer = null;

function showStatus(cls, text) {
  if (hideTimer !== null) {
    clearTimeout(hideTimer);
    hideTimer = null;
  }
  overlay.classList.remove('hidden');
  statusText.className = cls;
  statusText.textContent = text;
}

function scheduleOverlayHide() {
  if (hideTimer !== null) clearTimeout(hideTimer);
  hideTimer = setTimeout(() => {
    overlay.classList.add('hidden');
    hideTimer = null;
  }, 2000);
}

listen('status', (event) => {
  const s = event.payload;
  switch (s.type) {
    case 'Connecting':
      showStatus('connecting', 'Connecting\u2026');
      break;
    case 'Streaming':
      showStatus('streaming', 'Connected');
      scheduleOverlayHide();
      break;
    case 'Reconnecting':
      showStatus('reconnecting',
        `Reconnecting (attempt ${s.data.attempt}, retry in ${s.data.delay_secs}s)\u2026`);
      break;
    case 'Error':
      showStatus('error', `Error: ${s.data.message}`);
      break;
  }
});

listen('frame', (event) => {
  frameImg.src = 'data:image/jpeg;base64,' + event.payload;
});
