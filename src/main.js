// In Tauri v2, the JS API is available via the injected window.__TAURI__ global.
// No npm install or bundler needed for static HTML frontends.
const { listen } = window.__TAURI__.event;

const frameImg = document.getElementById('frame');
const overlay = document.getElementById('overlay');
const statusText = document.getElementById('status-text');
const statusDetail = document.getElementById('status-detail');
const statusStats = document.getElementById('status-stats');

let connectedAt = null;
let frameCount = 0;
let uptimeInterval = null;

function showStatus(cls, text) {
  overlay.classList.remove('connecting', 'streaming', 'waiting', 'error');
  overlay.classList.add(cls);
  statusText.textContent = text;
}

function formatUptime(ms) {
  const totalSecs = Math.floor(ms / 1000);
  const h = Math.floor(totalSecs / 3600);
  const m = Math.floor((totalSecs % 3600) / 60);
  const s = totalSecs % 60;
  if (h > 0) return `${h}h ${m}m ${s}s`;
  if (m > 0) return `${m}m ${s}s`;
  return `${s}s`;
}

function updateDetail() {
  const parts = [];
  if (connectedAt) {
    parts.push(formatUptime(Date.now() - connectedAt));
  }
  parts.push(`${frameCount} frames`);
  statusDetail.textContent = parts.join(' \u2022 ');
}

function startUptimeTimer() {
  stopUptimeTimer();
  updateDetail();
  uptimeInterval = setInterval(updateDetail, 1000);
}

function stopUptimeTimer() {
  if (uptimeInterval !== null) {
    clearInterval(uptimeInterval);
    uptimeInterval = null;
  }
}

listen('status', (event) => {
  const s = event.payload;
  switch (s.type) {
    case 'Connecting': {
      const a = s.data.attempt;
      const label = a === 0 ? 'Connecting\u2026' : `Connecting (attempt ${a})\u2026`;
      showStatus('connecting', label);
      if (a === 0) statusDetail.textContent = '';
      break;
    }
    case 'Streaming':
      connectedAt = Date.now();
      frameCount = 0;
      showStatus('streaming', 'Connected');
      startUptimeTimer();
      break;
    case 'Waiting':
      stopUptimeTimer();
      showStatus('waiting',
        `Retrying in ${s.data.delay_secs}s (attempt ${s.data.attempt})\u2026`);
      updateDetail();
      break;
    case 'Error':
      stopUptimeTimer();
      showStatus('error', `Error: ${s.data.message}`);
      updateDetail();
      break;
  }
});

function formatBytes(bytes) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(0)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

listen('stats', (event) => {
  const s = event.payload;
  const cpu = s.cpu_percent.toFixed(1);
  const mem = formatBytes(s.rss_bytes);
  statusStats.textContent = `CPU ${cpu}% \u2022 RSS ${mem}`;
});

// Track the previous blob URL so we can revoke it and free memory.
let prevBlobUrl = null;

listen('frame', (event) => {
  // Decode base64 → binary → Blob → object URL.
  // This avoids WebKit re-parsing a huge data URI string on every frame and
  // prevents memory buildup from stale data URIs.
  const raw = atob(event.payload);
  const bytes = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);
  const blob = new Blob([bytes], { type: 'image/jpeg' });
  const url = URL.createObjectURL(blob);

  if (prevBlobUrl) URL.revokeObjectURL(prevBlobUrl);
  prevBlobUrl = url;
  frameImg.src = url;

  frameCount++;
  // Ensure connected state is shown even if the Streaming event was missed
  if (!connectedAt) {
    connectedAt = Date.now();
    showStatus('streaming', 'Connected');
    startUptimeTimer();
  }
  updateDetail();
});
