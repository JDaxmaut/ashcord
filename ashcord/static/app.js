// CrabCord client: chat + WebRTC mesh voice + RNNoise denoiser
'use strict';
const $ = (id) => document.getElementById(id);

const state = {
  id: null, name: '', ws: null, connected: false,
  users: [], voicePeers: new Map(), // id -> {pc, audio, name}
  localStream: null, processedStream: null, audioCtx: null, worklet: null,
  nsEnabled: true, muted: false, inVoice: false,
};

const COLORS = ['#5865f2','#eb459e','#57f287','#fee75c','#ed4245','#9b59b6','#1abc9c','#e67e22'];
const colorFor = (name) => COLORS[[...name].reduce((a,c)=>a+c.charCodeAt(0),0) % COLORS.length];
const esc = (s) => s.replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));

function toast(text, ms = 3200) {
  const t = $('toast');
  t.textContent = text;
  t.classList.remove('hidden');
  clearTimeout(t._h);
  t._h = setTimeout(() => t.classList.add('hidden'), ms);
}

// ---------- WebSocket ----------
function connect() {
  const proto = location.protocol === 'https:' ? 'wss' : 'ws';
  const ws = new WebSocket(`${proto}://${location.host}/ws`);
  state.ws = ws;
  ws.onopen = () => {
    state.connected = true;
    $('conn-status').textContent = 'в сети';
    $('conn-status').classList.add('online');
    ws.send(JSON.stringify({ type: 'join', name: state.name }));
  };
  ws.onmessage = (e) => handle(JSON.parse(e.data));
  ws.onclose = () => {
    state.connected = false;
    $('conn-status').textContent = 'переподключение…';
    $('conn-status').classList.remove('online');
    setTimeout(connect, 1500);
  };
}
const send = (obj) => state.ws && state.ws.readyState === 1 && state.ws.send(JSON.stringify(obj));

function handle(m) {
  switch (m.type) {
    case 'welcome':
      state.id = m.id;
      state.users = m.users;
      renderUsers();
      $('my-name').textContent = state.name;
      $('my-avatar').textContent = state.name[0]?.toUpperCase() || '?';
      $('my-avatar').style.background = colorFor(state.name);
      systemMsg(`Добро пожаловать, ${state.name}! Голосовой канал слева, шумодав RNNoise включается в голосе.`);
      break;
    case 'presence':
      state.users = m.users;
      renderUsers();
      break;
    case 'chat':
      addMsg(m);
      break;
    case 'voice-peers':
      for (const p of m.peers) createPeer(p.id, p.name, true);
      updateVoiceUI();
      break;
    case 'voice-peer-joined':
      toast(`${m.name} присоединился к голосовому каналу`);
      createPeer(m.id, m.name, false);
      updateVoiceUI();
      break;
    case 'voice-peer-left':
      removePeer(m.id);
      updateVoiceUI();
      break;
    case 'signal':
      onSignal(m.from, m.data);
      break;
  }
}

// ---------- Chat UI ----------
function addMsg(m) {
  const box = $('messages');
  const nearBottom = box.scrollHeight - box.scrollTop - box.clientHeight < 140;
  const el = document.createElement('div');
  el.className = 'msg';
  const time = new Date(m.ts).toLocaleTimeString('ru-RU', { hour: '2-digit', minute: '2-digit' });
  el.innerHTML = `
    <div class="avatar" style="background:${colorFor(m.name)}">${esc(m.name[0]?.toUpperCase() || '?')}</div>
    <div class="msg-body">
      <div class="msg-head"><span class="msg-author" style="color:${colorFor(m.name)}">${esc(m.name)}</span><span class="msg-time">${time}</span></div>
      <div class="msg-text">${esc(m.text)}</div>
    </div>`;
  box.appendChild(el);
  if (nearBottom) box.scrollTop = box.scrollHeight;
}
function systemMsg(text) {
  const box = $('messages');
  const el = document.createElement('div');
  el.className = 'msg system';
  el.textContent = '🦀 ' + text;
  box.appendChild(el);
  box.scrollTop = box.scrollHeight;
}
function renderUsers() {
  const list = $('member-list');
  list.innerHTML = '';
  $('members-label').textContent = `Участники — ${state.users.length}`;
  const voiceUsers = state.users.filter(u => u.voice);
  $('voice-count').textContent = voiceUsers.length ? `${voiceUsers.length}` : '';
  const vm = $('voice-members');
  vm.innerHTML = '';
  for (const u of state.users) {
    const el = document.createElement('div');
    el.className = 'member';
    el.innerHTML = `
      <div class="avatar" style="background:${colorFor(u.name)}">${esc(u.name[0]?.toUpperCase() || '?')}</div>
      <div><div class="member-name">${esc(u.name)}${u.id === state.id ? ' (вы)' : ''}</div>
      ${u.voice ? '<div class="member-voice">🔊 в голосе</div>' : ''}</div>`;
    list.appendChild(el);
    if (u.voice) {
      const v = document.createElement('div');
      v.className = 'voice-member';
      v.id = `vm-${u.id}`;
      v.innerHTML = `<span class="dot"></span>${esc(u.name)}`;
      vm.appendChild(v);
    }
  }
}

// ---------- Audio: mic -> RNNoise worklet -> processed stream ----------
async function initAudio() {
  const raw = await navigator.mediaDevices.getUserMedia({
    audio: { echoCancellation: true, noiseSuppression: false, autoGainControl: true },
    video: false,
  });
  state.localStream = raw;
  const ctx = new AudioContext({ sampleRate: 48000 });
  state.audioCtx = ctx;
  await ctx.audioWorklet.addModule('denoise-worklet.js');
  const node = new AudioWorkletNode(ctx, 'denoise-processor');
  state.worklet = node;

  const wasmBytes = await (await fetch('denoise.wasm')).arrayBuffer();
  node.port.postMessage({ type: 'init', bytes: wasmBytes });
  node.port.onmessage = (e) => {
    if (e.data.type === 'ready') { $('ns-badge').textContent = 'RNNoise ON'; toast('Шумодав RNNoise активен 🎙'); }
    if (e.data.type === 'error') toast('Ошибка шумодава: ' + e.data.message);
    if (e.data.type === 'vad') {
      const me = $(`vm-${state.id}`);
      if (me) me.classList.toggle('speaking', e.data.prob > 0.6);
    }
  };

  const src = ctx.createMediaStreamSource(raw);
  const dst = ctx.createMediaStreamDestination();
  src.connect(node);
  node.connect(dst);
  state.processedStream = dst.stream;

  // level meter
  const analyser = ctx.createAnalyser();
  analyser.fftSize = 512;
  node.connect(analyser);
  const data = new Uint8Array(analyser.fftSize);
  (function meter() {
    if (!state.inVoice) return;
    analyser.getByteTimeDomainData(data);
    let peak = 0;
    for (let i = 0; i < data.length; i++) peak = Math.max(peak, Math.abs(data[i] - 128) / 128);
    $('level-fill').style.width = Math.min(100, peak * 180) + '%';
    requestAnimationFrame(meter);
  })();
}

// ---------- WebRTC mesh ----------
const RTC_CONFIG = { iceServers: [{ urls: 'stun:stun.l.google.com:19302' }] };

async function createPeer(id, name, initiator) {
  if (state.voicePeers.has(id)) return;
  const pc = new RTCPeerConnection(RTC_CONFIG);
  const entry = { pc, name, audio: null };
  state.voicePeers.set(id, entry);

  for (const track of state.processedStream.getAudioTracks()) pc.addTrack(track, state.processedStream);
  pc.ontrack = (e) => {
    let audio = entry.audio;
    if (!audio) {
      audio = new Audio();
      audio.autoplay = true;
      entry.audio = audio;
    }
    audio.srcObject = e.streams[0];
    audio.play().catch(() => {});
  };
  pc.onicecandidate = (e) => e.candidate && send({ type: 'signal', to: id, data: { candidate: e.candidate } });
  pc.onconnectionstatechange = () => {
    if (['failed', 'closed', 'disconnected'].includes(pc.connectionState)) removePeer(id);
  };

  if (initiator) {
    const offer = await pc.createOffer();
    await pc.setLocalDescription(offer);
    send({ type: 'signal', to: id, data: { sdp: pc.localDescription } });
  }
}

async function onSignal(from, data) {
  let entry = state.voicePeers.get(from);
  if (!entry) {
    const u = state.users.find(u => u.id === from);
    await createPeer(from, u ? u.name : `peer-${from}`, false);
    entry = state.voicePeers.get(from);
  }
  const pc = entry.pc;
  try {
    if (data.sdp) {
      await pc.setRemoteDescription(data.sdp);
      if (data.sdp.type === 'offer') {
        const answer = await pc.createAnswer();
        await pc.setLocalDescription(answer);
        send({ type: 'signal', to: from, data: { sdp: pc.localDescription } });
      }
    } else if (data.candidate) {
      await pc.addIceCandidate(data.candidate);
    }
  } catch (err) { console.warn('signal error', err); }
}

function removePeer(id) {
  const entry = state.voicePeers.get(id);
  if (!entry) return;
  try { entry.pc.close(); } catch {}
  if (entry.audio) { entry.audio.srcObject = null; }
  state.voicePeers.delete(id);
}

function updateVoiceUI() {
  $('voice-status-text').textContent = `Голос: подключено • ${state.voicePeers.size + 1} чел.`;
}

// ---------- Voice controls ----------
async function joinVoice() {
  if (state.inVoice) return;
  try {
    await initAudio();
  } catch (err) {
    toast('Не удалось получить микрофон: ' + err.message);
    return;
  }
  state.inVoice = true;
  $('voice-bar').classList.remove('hidden');
  $('voice-channel').classList.add('active');
  send({ type: 'voice-join' });
  updateVoiceUI();
}
function leaveVoice() {
  if (!state.inVoice) return;
  send({ type: 'voice-leave' });
  for (const id of [...state.voicePeers.keys()]) removePeer(id);
  if (state.localStream) state.localStream.getTracks().forEach(t => t.stop());
  if (state.audioCtx) state.audioCtx.close();
  state.inVoice = false;
  state.worklet = null;
  $('voice-bar').classList.add('hidden');
  $('voice-channel').classList.remove('active');
  renderUsers();
}

// ---------- Wire up ----------
$('join-btn').onclick = () => {
  const name = $('nick').value.trim();
  if (!name) { toast('Введи ник'); return; }
  state.name = name;
  $('login').classList.add('hidden');
  $('app').classList.remove('hidden');
  connect();
};
$('nick').addEventListener('keydown', e => e.key === 'Enter' && $('join-btn').click());
$('send-btn').onclick = sendChat;
$('msg-input').addEventListener('keydown', e => e.key === 'Enter' && sendChat());
function sendChat() {
  const text = $('msg-input').value.trim();
  if (!text) return;
  send({ type: 'chat', text });
  $('msg-input').value = '';
}
$('voice-channel').onclick = () => state.inVoice ? leaveVoice() : joinVoice();
$('leave-btn').onclick = leaveVoice;
$('mute-btn').onclick = () => {
  state.muted = !state.muted;
  if (state.processedStream) state.processedStream.getAudioTracks().forEach(t => t.enabled = !state.muted);
  $('mute-btn').classList.toggle('muted', state.muted);
  $('mute-btn').textContent = state.muted ? '🔇 Замьючен' : '🎤 Микрофон';
};
$('ns-toggle').onclick = () => {
  state.nsEnabled = !state.nsEnabled;
  if (state.worklet) state.worklet.port.postMessage({ type: 'toggle', enabled: state.nsEnabled });
  $('ns-toggle').classList.toggle('active', state.nsEnabled);
  const badge = $('ns-badge');
  badge.textContent = state.nsEnabled ? 'RNNoise ON' : 'RNNoise OFF';
  badge.classList.toggle('off', !state.nsEnabled);
};
