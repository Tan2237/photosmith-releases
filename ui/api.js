// SPDX-FileCopyrightText: 2026 TanYu
// SPDX-License-Identifier: AGPL-3.0-only

// PhotoSmith API 客户端。所有请求都走同源，由 `photosmith serve` 提供。
'use strict';

const API = (() => {
  const base = '';

  async function json(path, opts) {
    const r = await fetch(base + path, {
      headers: { 'content-type': 'application/json' },
      ...opts,
    });
    if (!r.ok) {
      let msg = r.statusText;
      try { const b = await r.json(); msg = b.error || msg; } catch {}
      throw new Error(msg);
    }
    if (r.status === 204) return null;
    return r.json();
  }

  /**
   * 订阅一个 SSE 端点。POST 带 body，因为 scan/apply/dedupe 都是动作。
   * 用 fetch + ReadableStream 而不是 EventSource —— EventSource 只支持 GET。
   */
  async function sse(path, body, onEvent, signal) {
    if (window.__PHOTOSMITH_DESKTOP__ === true) {
      return desktopSse(path, body, onEvent, signal);
    }
    const r = await fetch(base + path, {
      method: 'POST',
      headers: { 'content-type': 'application/json', accept: 'text/event-stream' },
      body: body ? JSON.stringify(body) : undefined,
      signal,
    });
    if (!r.ok) {
      let msg = r.statusText;
      try { const b = await r.json(); msg = b.error || msg; } catch {}
      throw new Error(msg);
    }

    const reader = r.body.getReader();
    const decoder = new TextDecoder();
    let buf = '';

    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      buf += decoder.decode(value, { stream: true });

      // SSE 以空行分隔事件
      let idx;
      while ((idx = buf.indexOf('\n\n')) >= 0) {
        const raw = buf.slice(0, idx);
        buf = buf.slice(idx + 2);
        for (const line of raw.split('\n')) {
          if (!line.startsWith('data:')) continue;
          const payload = line.slice(5).trim();
          if (!payload) continue;
          let ev;
          try { ev = JSON.parse(payload); } catch { continue; }
          onEvent(ev);
        }
      }
    }
  }

  let streamSeq = 0;
  const streams = new Map();

  function consumeStream(s, chunk) {
    s.buf += chunk;
    let idx;
    while ((idx = s.buf.indexOf(String.fromCharCode(10, 10))) >= 0) {
      const raw = s.buf.slice(0, idx);
      s.buf = s.buf.slice(idx + 2);
      for (const line of raw.split(String.fromCharCode(10))) {
        if (!line.startsWith('data:')) continue;
        const payload = line.slice(5).trim();
        if (!payload) continue;
        try { s.onEvent(JSON.parse(payload)); } catch {}
      }
    }
  }

  window.__photosmithStreamData = (id, chunk) => {
    const s = streams.get(Number(id));
    if (s) consumeStream(s, chunk);
  };
  window.__photosmithStreamEnd = (id, error) => {
    const key = Number(id);
    const s = streams.get(key);
    if (!s) return;
    streams.delete(key);
    if (error) s.reject(new Error(error));
    else s.resolve();
  };

  function desktopSse(path, body, onEvent, signal) {
    const id = ++streamSeq;
    return new Promise((resolve, reject) => {
      const s = { buf: '', onEvent, resolve, reject };
      streams.set(id, s);
      const fail = (e) => {
        if (streams.delete(id)) reject(e instanceof Error ? e : new Error(String(e)));
      };
      if (signal) signal.addEventListener('abort', () => fail(new Error('操作已取消')), { once: true });
      fetch(base + path, {
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          accept: 'text/event-stream',
          'x-photosmith-stream-id': String(id),
        },
        body: body ? JSON.stringify(body) : undefined,
        signal,
      }).then(async (r) => {
        if (r.status === 202) return;
        let msg = r.statusText || '桌面事件桥启动失败';
        try { const b = await r.json(); msg = b.error || msg; } catch {}
        fail(new Error(msg));
      }).catch(fail);
    });
  }

  return {
    state:     () => json('/api/state'),
    config:    () => json('/api/config'),
    saveConfig:(c) => json('/api/config', { method: 'POST', body: JSON.stringify(c) }),
    layoutPreview:(rule) => json('/api/layout/preview', { method: 'POST', body: JSON.stringify(rule) }),
    detect:    (p) => json('/api/detect?path=' + encodeURIComponent(p)),
    plan:      () => json('/api/plan'),
    skip:      (ids, skip) => json('/api/plan/skip', { method: 'POST', body: JSON.stringify({ ids, skip }) }),
    planDecisions: (decisions) => json('/api/plan/decisions', { method: 'POST', body: JSON.stringify({ decisions }) }),
    trash:     () => json('/api/trash'),
    trashRestore: (stored) => json('/api/trash/restore', { method: 'POST', body: JSON.stringify({ stored }) }),
    trashPurge:   (stored) => json('/api/trash/purge',   { method: 'POST', body: JSON.stringify({ stored }) }),
    trashExpire:  (dry)    => json('/api/trash/expire',  { method: 'POST', body: JSON.stringify({ dry_run: dry }) }),
    dedupeTrash: (paths, allowSimilar) => json('/api/dedupe/trash', { method: 'POST', body: JSON.stringify({ paths, allow_similar: allowSimilar }) }),
    report:    () => json('/api/report'),
    browse:    (p, dirsOnly) => json('/api/browse?path=' + encodeURIComponent(p || '') + (dirsOnly ? '&dirs_only=true' : '')),
    drives:    () => json('/api/drives'),
    presets:   () => json('/api/presets'),
    savePreset: (preset) => json('/api/presets', { method: 'POST', body: JSON.stringify(preset) }),
    deletePreset: (name) => json('/api/presets/' + encodeURIComponent(name), { method: 'DELETE' }),
    stopApply: () => json('/api/apply/stop', { method: 'POST' }),
    preview:   (p) => '/api/preview?path=' + encodeURIComponent(p),

    scan:  (onEvent, signal) => sse('/api/scan', {}, onEvent, signal),
    apply: (opts, onEvent, signal) => sse('/api/apply', opts || {}, onEvent, signal),
    dedupe:(opts, onEvent, signal) => sse('/api/dedupe', opts || { tier: 3 }, onEvent, signal),
  };
})();
