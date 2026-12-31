// SPDX-FileCopyrightText: 2026 TanYu
// SPDX-License-Identifier: AGPL-3.0-only

// PhotoSmith 前端。整理数据来自本地引擎，版本检查由用户手动触发。
'use strict';

const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => Array.from(r.querySelectorAll(s));
const app = $('#app');
const esc = (s) => String(s == null ? '' : s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
const pad2 = (n) => String(n).padStart(2, '0');

// ---------- 格式化 ----------

const fmtBytes = (b) => {
  if (!b) return '0 B';
  const u = ['B', 'KB', 'MB', 'GB', 'TB'];
  let v = b, i = 0;
  while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; }
  return (i === 0 ? v : v.toFixed(v >= 100 ? 0 : 1)) + ' ' + u[i];
};
const fmtMB = (mb) => fmtBytes(mb * 1024 * 1024);
const fmtSec = (s) => {
  if (s == null) return '—';
  if (s < 60) return s + ' 秒';
  const m = Math.floor(s / 60), r = Math.round(s % 60);
  return m + ' 分' + (r ? ' ' + r + ' 秒' : '');
};
const fmtRate = (r) => (r >= 10 ? r.toFixed(0) : r.toFixed(1)) + ' 文件/秒';

// ---------- 原子与预设（与引擎 layout.rs 共用同一组名称）----------

const PRESETS = [
  { id: 'device-y-md', name: '按机型 / 年 / 月日', tokens: ['{device}', '{yyyy}', '{MM}{dd}'], tpl: '{original}', desc: '按设备分机、再按年份和月日归档，保留原文件名。' },
  { id: 'device-y-m-d', name: '按机型 / 年 / 月 / 日', tokens: ['{device}', '{yyyy}', '{MM}', '{dd}'], tpl: '{original}', desc: '机型往下拆到月、日三层，适合按天逐层浏览。' },
  { id: 'brand-model-ymd', name: '按品牌 / 机型 / 年月日', tokens: ['{brand}', '{device}', '{yyyy}{MM}{dd}'], tpl: '{original}', desc: '先品牌后机型，最后按完整日期单层归档。' },
  { id: 'place-ymd', name: '按地点 / 年月日', tokens: ['{location}', '{yyyy}{MM}{dd}'], tpl: '{original}', desc: '以拍摄地点为主目录，适合旅行与活动照片。' },
  { id: 'ftype-y-m', name: '按文件类型 / 年 / 月', tokens: ['{file_type}', '{yyyy}', '{MM}'], tpl: '{original}', desc: 'RAW、JPEG、视频先分开，再按年月归档。' },
  { id: 'devtype-year', name: '按设备类型 / 年', tokens: ['{device_type}', '{yyyy}'], tpl: '{original}', desc: '相机、手机、无人机分开，再按年份归档。' },
  { id: 'y-m-d', name: '按年 / 月 / 日', tokens: ['{yyyy}', '{MM}', '{dd}'], tpl: '{original}', desc: '不区分设备，严格按拍摄日期分三层。' },
  { id: 'ymd-flat', name: '按年月日平铺', tokens: ['{yyyy}{MM}{dd}'], tpl: '{original}', desc: '所有文件平铺在单个日期目录中，路径最短。' },
  { id: 'model-timestamp', name: '按机型 + 拍摄时间重命名', tokens: ['{device}', '{yyyy}'], tpl: '{yyyy}{MM}{dd}_{HH}{mm}{ss}_{original}', desc: '目录按机型和年份，文件名前加拍摄时间，便于排序。' },
  { id: 'phone-ym', name: '手机相册 · 年 / 月', tokens: ['{yyyy}', '{MM}'], tpl: '{original}', desc: '适合手机与社交软件导出的图片，按月归档。' },
  { id: 'card-backup', name: '相机卡备份 · 年 / 月日', tokens: ['{yyyy}', '{MM}{dd}'], tpl: '{original}', desc: '相机卡原样备份，只按年月日分目录。' },
  { id: 'custom', name: '自定义', tokens: ['{device}', '{yyyy}', '{MM}{dd}'], tpl: '{original}', desc: '自由组合原子令牌与文本片段。' },
];
const ATOMS = [
  { token: '{yyyy}', label: '年', ico: 'i-calendar' },
  { token: '{MM}', label: '月', ico: 'i-calendar' },
  { token: '{dd}', label: '日', ico: 'i-calendar' },
  { token: '{HH}', label: '时', ico: 'i-clock' },
  { token: '{mm}', label: '分', ico: 'i-clock' },
  { token: '{ss}', label: '秒', ico: 'i-clock' },
  { token: '{device}', label: '机型', ico: 'i-camera' },
  { token: '{brand}', label: '品牌', ico: 'i-camera' },
  { token: '{device_type}', label: '设备类型', ico: 'i-drone' },
  { token: '{country}', label: '国家', ico: 'i-pin' },
  { token: '{province}', label: '省', ico: 'i-pin' },
  { token: '{state}', label: '州', ico: 'i-pin' },
  { token: '{city}', label: '市', ico: 'i-pin' },
  { token: '{district}', label: '区/县', ico: 'i-pin' },
  { token: '{location}', label: '地点', ico: 'i-pin' },
  { token: '{file_type}', label: '文件类型', ico: 'i-file' },
  { token: '{original}', label: '原名（含扩展名）', ico: 'i-file', fileOnly: true },
  { token: '{stem}', label: '原主文件名', ico: 'i-file', fileOnly: true },
  { token: '{ext}', label: '原扩展名', ico: 'i-file', fileOnly: true },
];
const ATOM_MAP = Object.fromEntries(ATOMS.map((atom) => [atom.token, atom]));
const ATOM_GROUPS = [
  { label: '日期时间', atoms: ['{yyyy}', '{MM}', '{dd}', '{HH}', '{mm}', '{ss}'] },
  { label: '设备', atoms: ['{device}', '{brand}', '{device_type}'] },
  { label: '地点', atoms: ['{country}', '{province}', '{state}', '{city}', '{district}', '{location}'] },
  { label: '文件', atoms: ['{file_type}', '{original}', '{stem}'] },
];
const COMBOS = [
  { label: '年月日', tokens: ['{yyyy}', '{MM}', '{dd}'] },
  { label: '月日', tokens: ['{MM}', '{dd}'] },
  { label: '时分秒', tokens: ['{HH}', '{mm}', '{ss}'] },
  { label: '完整时间戳', tokens: ['{yyyy}', '{MM}', '{dd}', '{HH}', '{mm}', '{ss}'] },
];

// ---------- 状态 ----------

const state = {
  view: 'organize',
  stage: 'path',
  booted: false,
  busy: false,

  // 配置
  source: [],
  destination: '',
  routes: [],
  mode: 'move',
  recursive: true,
  verifyMode: 'header',
  configPath: '',
  srcDriver: null,
  dstDriver: null,
  indexed: 0,

  // 规则
  ruleTokens: ['{device}', '{yyyy}', '{MM}{dd}'],
  ruleTemplate: '{original}',
  configName: '按机型 / 年 / 月日',
  configId: 'device-y-md',

  // 扫描
  scanning: false,
  scanned: false,
  scanMeta: null,

  // 计划
  plan: null,
  planLoaded: false,
  expanded: new Set(),
  selected: 'root',
  decisions: {},
  conflictPage: 0,
  conflictKind: '',
  groupPage: 0,

  // 执行
  running: false,
  runState: 'idle', // idle | running | done | stopped | failed
  processed: 0,
  total: 0,
  failed: 0,
  speed: 0,
  bytesDone: 0,
  bytesTotal: 0,
  eta: null,
  concurrency: { read: 0, write: 0 },
  execTab: 'all',
  execRows: [],
  failedRows: [],

  // 去重
  dedupeTiers: {},
  dedupeGroups: [],
  dedupeRunning: false,
  dedupeMoving: false,
  dedupeDone: false,
  similarity: false,
  similarityThreshold: 8,
  similarStats: null,
  dedupeCompare: [],
  reviewChecks: new Set(),
  dupMoved: new Set(),

  // 用户保存的命名配置
  userPresets: [],
  drives: {},

  // 隔离区
  trash: [],
  qChecked: new Set(),
  quarantineTab: 'all',
};

let planRoot = null;
let nodeMap = new Map();

// ---------- 计划：从引擎的 plan.json 构造树 ----------

function planItemToFile(item) {
  const name = item.target.split('\\').pop();
  const baseName = name.replace(/\.[^.]+$/, '');
  const ext = name.slice(baseName.length);
  const srcName = item.source.split('\\').pop();
  const reasonKind = item.reason.split('=')[0];
  return {
    id: item.id,
    name,
    baseName,
    ext,
    srcName,
    sizeBytes: item.bytes,
    sizeMB: item.bytes / 1048576,
    src: item.source,
    dest: item.target,
    destDir: item.target.slice(0, item.target.length - name.length - 1),
    destName: name,
    conflict: !!item.conflict,
    conflictKind: item.conflict,
    onSameName: item.on_same_name || null,
    skip: item.skip,
    reason: item.reason,
    reasonKind,
    place: item.place || null,
    gps: item.gps || null,
    device: deviceFromTarget(item.target),
  };
}

// 目标路径里的设备层不再是「倒数第 4 层」：布局可配置（年/月/日、地点、文件类型
// 都可能出现），写死层号会在用户改规则后取到错误的层。改为从内向外跳过纯日期层。
function deviceFromTarget(target) {
  const dirs = target.split('\u005C').slice(0, -1);
  const isDate = (s) => /^(19|20)\d{2}$/.test(s) || /^\d{2}$/.test(s) || /^\d{4}$/.test(s) || /^\d{8}$/.test(s);
  for (let i = dirs.length - 1; i >= 0; i--) {
    if (!isDate(dirs[i])) return dirs[i];
  }
  return '未知设备';
}
function deviceChip(name, count) {
  const item = ((state.plan && state.plan.items) || []).find((i) => i.device && deviceFromTarget(i.target) === name);
  const d = item && item.device;
  const labels = { camera: '相机', phone: '手机', drone: '无人机', action_cam: '运动相机', other: '其他' };
  const suffix = d ? ' · ' + Math.round(d.confidence * 100) + '%' : '';
  const title = d ? labels[d.class] + ' · ' + d.evidence.join('；') : '';
  return '<span class="device-chip' + (name === '未知设备' ? ' is-unknown' : '') + '" title="' + esc(title) + '">'
    + '<svg class="ico"><use href="#' + (name === '未知设备' ? 'i-warning' : 'i-camera') + '"/></svg>'
    + esc(name) + suffix + ' <span class="num">' + count + '</span></span>';
}

function stripTrailingSep(p) {
  return String(p || '').replace(/[\\/]+$/, '');
}

function configuredRoots() {
  const out = [];
  const seen = new Set();
  [state.destination].concat((state.routes || []).map((r) => r.destination)).forEach((root) => {
    const clean = stripTrailingSep(root);
    if (!clean) return;
    const key = clean.toLowerCase();
    if (seen.has(key)) return;
    seen.add(key);
    out.push(clean);
  });
  return out;
}

// 计划项的实际目标根：按最长前缀匹配，避免一个根是另一个根的前缀时归错组。
function rootForTarget(target) {
  const lower = String(target || '').toLowerCase();
  const roots = configuredRoots().sort((a, b) => b.length - a.length);
  for (const root of roots) {
    const r = root.toLowerCase();
    if (lower === r || lower.startsWith(r + '\\') || lower.startsWith(r + '/')) return root;
  }
  return stripTrailingSep(state.destination);
}

function deviceGroups() {
  const map = new Map();
  ((state.plan && state.plan.items) || []).forEach((item) => {
    const name = deviceFromTarget(item.target);
    map.set(name, (map.get(name) || 0) + 1);
  });
  return Array.from(map, ([name, count]) => ({ name, count }));
}

function buildPlanTree(plan) {
  const byRoot = new Map();
  const ensureRoot = (rootPath) => {
    const key = rootPath.toLowerCase();
    let node = byRoot.get(key);
    if (!node) {
      node = {
        id: 'root-node:' + byRoot.size,
        name: rootPath,
        path: rootPath,
        segs: [],
        depth: 0,
        isTargetRoot: true,
        files: [],
        children: [],
        childMap: new Map(),
      };
      byRoot.set(key, node);
    }
    return node;
  };

  plan.items.forEach((item) => {
    const f = planItemToFile(item);
    const rootPath = rootForTarget(item.target);
    const root = ensureRoot(rootPath);
    // 目标路径去掉匹配到的根前缀后的各级目录
    const rel = item.target.slice(rootPath.length).replace(/^[\\/]+/, '');
    const parts = rel.split(/[\\/]+/).filter(Boolean);
    parts.pop(); // 去掉文件名
    let node = root;
    parts.forEach((part) => {
      let child = node.childMap.get(part);
      if (!child) {
        const segs = node.segs.concat(part);
        child = {
          id: node.id + '/' + part,
          name: part,
          path: node.path + '\\' + part,
          segs,
          depth: node.depth + 1,
          files: [],
          children: [],
          childMap: new Map(),
        };
        node.childMap.set(part, child);
        node.children.push(child);
      }
      node = child;
    });
    node.files.push(f);
  });

  let rootNodes = Array.from(byRoot.values());
  if (!rootNodes.length) {
    const fallback = stripTrailingSep(state.destination);
    rootNodes = [{
      id: 'root', name: fallback, path: fallback, segs: [], depth: 0,
      isTargetRoot: true, files: [], children: [], childMap: new Map(),
    }];
  }

  const rebase = (n, id, depth) => {
    n.id = id;
    n.depth = depth;
    n.children.forEach((c, i) => rebase(c, id + '/' + i, depth + 1));
  };

  let root;
  if (rootNodes.length === 1) {
    root = rootNodes[0];
    rebase(root, 'root', 0);
  } else {
    root = {
      id: 'root',
      name: '全部目标根',
      path: '全部目标根',
      segs: [],
      depth: 0,
      virtual: true,
      files: [],
      children: rootNodes,
      childMap: new Map(),
    };
    rootNodes.forEach((n, i) => rebase(n, 'root:' + i, 1));
  }

  const finalize = (n) => {
    n.children.sort((a, b) => a.name.localeCompare(b.name, 'zh-Hans', { numeric: true }));
    n.children.forEach(finalize);
    n.count = n.files.length + n.children.reduce((s, c) => s + c.count, 0);
    n.sizeMB = n.files.reduce((s, f) => s + f.sizeMB, 0) + n.children.reduce((s, c) => s + c.sizeMB, 0);
  };
  finalize(root);

  planRoot = root;
  nodeMap = new Map();
  const walk = (n) => { nodeMap.set(n.id, n); n.children.forEach(walk); };
  walk(root);
}

function collectFiles(node) {
  let out = node.files.slice();
  node.children.forEach((c) => { out = out.concat(collectFiles(c)); });
  return out;
}

function resetPlanSelection(preferPath) {
  if (!planRoot) return;
  state.expanded = new Set(['root']);
  state.selected = 'root';
  planRoot.children.slice(0, 3).forEach((c) => state.expanded.add(c.id));
  if (preferPath) {
    const node = nodeMap.get(preferPath);
    if (node) {
      state.selected = node.id;
      let n = node;
      while (n) {
        state.expanded.add(n.id);
        n = Array.from(nodeMap.values()).find((x) => x.children.includes(n));
      }
    }
  }
}

// ---------- 渲染：树 ----------

function renderTree() {
  const el = $('#planTree');
  if (!el || !planRoot) return;
  let html = '';
  const walk = (node) => {
    const expandable = node.children.length > 0 || node.files.length > 0;
    const open = state.expanded.has(node.id);
    const sel = state.selected === node.id;
    const icon = node.isTargetRoot && node.path === stripTrailingSep(state.destination)
      ? badgeIcon(state.dstDriver?.kind) : 'i-folder';
    html += '<button class="tree-row' + (sel ? ' is-sel' : '') + (node.depth === 0 ? ' tree-root' : '') + '" style="--d:' + node.depth + '" data-node="' + esc(node.id) + '" role="treeitem" aria-expanded="' + open + '" aria-selected="' + sel + '">'
      + '<span class="twisty">' + (expandable ? '<svg class="ico" style="width:12px;height:12px"><use href="#i-chev-r"/></svg>' : '') + '</span>'
      + '<svg class="tree-ico"><use href="#' + icon + '"/></svg>'
      + '<span class="tree-name" title="' + esc(node.path || node.name) + '">' + esc(node.name) + '</span>'
      + '<span class="tree-count">' + node.count + '</span></button>';
    if (open && node.children.length) node.children.forEach(walk);
    if (open && node.files.length) {
      node.files.slice(0, 4).forEach((f) => {
        html += '<div class="tree-file" style="--d:' + (node.depth + 1) + '"><span class="fdot' + (f.conflict ? ' is-warn' : '') + '"></span><span>' + esc(f.name) + '</span><span style="margin-left:auto;color:var(--faint)">' + fmtMB(f.sizeMB) + '</span></div>';
      });
      if (node.files.length > 4) html += '<div class="tree-more" style="--d:' + (node.depth + 1) + '">还有 ' + (node.files.length - 4) + ' 个文件</div>';
    }
  };
  walk(planRoot);
  el.innerHTML = html;

  $$('.tree-row', el).forEach((btn) => {
    btn.addEventListener('click', () => {
      const id = btn.dataset.node;
      const node = nodeMap.get(id);
      if (!node) return;
      state.selected = id;
      if (node.children.length || node.files.length) {
        if (state.expanded.has(id)) state.expanded.delete(id);
        else state.expanded.add(id);
      }
      renderTree();
      renderDetail();
    });
  });
}

function renderDetail() {
  if (!planRoot) return;
  const node = nodeMap.get(state.selected) || planRoot;
  const direct = node.files;
  const all = collectFiles(node);
  const files = direct.length ? direct : all;
  const shown = files.slice(0, 12);

  const title = node.path || planRoot.name;
  $('#detailTitle').innerHTML = esc(title).replace(/\\/g, '<span class="sep">\\</span>');
  let sub = node.count + ' 个文件 · ' + fmtMB(node.sizeMB);
  if (node.children.length) sub += ' · ' + node.children.length + ' 个子目录';
  $('#detailSub').textContent = sub;

  const srcKind = state.srcDriver ? state.srcDriver.kind : 'unknown';
  const dstKind = state.dstDriver ? state.dstDriver.kind : 'unknown';
  const badge = (kind, label) => {
    const cls = kind === 'cloud_mount' ? 'badge--cloud' : kind === 'removable' ? 'badge--camera' : 'badge--local';
    const ico = kind === 'cloud_mount' ? 'i-cloud' : kind === 'removable' ? 'i-card' : 'i-drive';
    return '<span class="badge ' + cls + '"><svg class="ico"><use href="#' + ico + '"/></svg>' + esc(label) + '</span>';
  };
  const tgtBadge = $('#planTargetBadge');
  if (tgtBadge) {
    tgtBadge.className = 'badge ' + badgeClass(dstKind);
    tgtBadge.innerHTML = '<svg class="ico"><use href="#' + badgeIcon(dstKind) + '"/></svg>' + esc(destLabel());
  }
  $('#detailBadges').innerHTML = badge(srcKind, sourceLabel())
    + '<span class="detail-arrow"><svg class="ico ico--sm"><use href="#i-arrow-r"/></svg></span>'
    + badge(dstKind, destLabel());

  // 两列等分时，域名前缀会把有信息量的末段目录挤掉：
  // 这里只显示「末两段目录 + 文件名」，完整路径留在 title 里，悬停可见。
  const SEP = String.fromCharCode(92);
  const tailDir = (dir) => {
    const parts = dir.split(SEP).filter(Boolean);
    return parts.length > 2 ? '…' + SEP + parts.slice(-2).join(SEP) : dir;
  };

  let html = '<div class="map-head"><span>原路径</span><span></span><span>新路径</span><span class="map-size" style="text-align:right">大小</span></div>';
  shown.forEach((f) => {
    const srcDir = f.src.slice(0, f.src.length - f.srcName.length);
    html += '<div class="map-row' + (f.skip ? ' is-skipped' : '') + '">'
      + '<div class="map-src" title="' + esc(f.src) + '"><i>' + esc(tailDir(srcDir) + SEP) + '</i><b>' + esc(f.srcName) + '</b></div>'
      + '<span class="map-arrow"><svg class="ico ico--sm"><use href="#i-arrow-r"/></svg></span>'
      + '<div class="map-dst" title="' + esc(f.dest) + '"><span class="cfolder">' + esc(tailDir(f.destDir) + SEP) + '</span><b>' + esc(f.destName) + '</b>'
      + (f.conflict ? ' <svg class="ico cwarn" style="width:11px;height:11px"><use href="#i-warning"/></svg>' : '') + '</div>'
      + '<div class="map-size">' + fmtMB(f.sizeMB) + '</div></div>';
  });
  if (!shown.length) html += '<div class="map-note"><svg class="ico ico--sm"><use href="#i-info"/></svg>此目录下没有文件</div>';
  else if (files.length > shown.length) html += '<div class="map-note"><svg class="ico ico--sm"><use href="#i-info"/></svg>此节点共有 ' + files.length + ' 个文件，仅显示前 ' + shown.length + ' 个</div>';
  $('#planDetail').innerHTML = html;
}

// ---------- 渲染：冲突 ----------

function activeConflicts() {
  if (!state.plan) return [];
  return state.plan.items.filter((i) => i.conflict).map(planItemToFile);
}
function decisionOf(f) {
  if (state.decisions[f.id]) return state.decisions[f.id];
  if (f.skip || f.onSameName === 'skip') return 'skip';
  return f.onSameName === 'overwrite' ? 'overwrite' : 'auto';
}

// 分页只控制可见行，跨页的冲突决策、勾选和对比都按文件身份保留。
function pageControls(page, pages) {
  if (pages < 2) return '';
  return '<div class="page-controls"><button type="button" class="btn btn--sm" data-page="' + (page - 1) + '"' + (page ? '' : ' disabled') + '>上一页</button>'
    + '<span>' + (page + 1) + ' / ' + pages + '</span>'
    + '<button type="button" class="btn btn--sm" data-page="' + (page + 1) + '"' + (page + 1 === pages ? ' disabled' : '') + '>下一页</button></div>';
}
function renderConflicts() {
  const el = $('#conflictBlock');
  if (!el) return;
  const list = activeConflicts();
  if (!list.length) {
    el.innerHTML = '<div class="conflict-empty"><svg class="ico" style="color:var(--success)"><use href="#i-check-c"/></svg>没有重名冲突。所有目标路径均可直接写入。</div>';
    return;
  }
  let auto = 0, skip = 0, over = 0;
  list.forEach((f) => {
    const d = decisionOf(f);
    if (d === 'auto') auto++; else if (d === 'skip') skip++; else over++;
  });

  const filtered = state.conflictKind ? list.filter((f) => f.conflictKind === state.conflictKind) : list;
  const pageSize = 5;
  const pages = Math.ceil(filtered.length / pageSize);
  const offset = state.conflictPage * pageSize;
  let html = '<div class="conflict-head"><svg class="ico"><use href="#i-warning"/></svg><strong>' + list.length + ' 个重名冲突</strong>'
    + '<select aria-label="筛选冲突" class="conflict-filter"><option value="">全部</option><option value="target_exists">目标已存在</option><option value="duplicate_name_in_plan">计划内重名</option></select>'
    + '<span class="conflict-sum">自动重命名 ' + auto + ' · 跳过 ' + skip + (over ? ' · 覆盖 ' + over : '') + '</span></div>';

  filtered.slice(offset, offset + pageSize).forEach((f) => {
    const d = decisionOf(f);
    html += '<div class="conflict-row">'
      + '<div class="c-file"><div class="c-name"><svg class="ico"><use href="#i-warning"/></svg>' + esc(f.name) + '</div>'
      + '<div class="c-meta" title="' + esc(f.src + ' → ' + f.dest) + '">' + (f.conflictKind === 'target_exists' ? '目标已存在' : '计划内重名') + ' · ' + fmtMB(f.sizeMB) + ' · ' + esc(f.destDir) + '</div></div>'
      + '<div class="seg" role="group">'
      + '<button data-conflict-id="' + esc(f.id) + '" data-decision="skip" class="' + (d === 'skip' ? 'is-on' : '') + '">跳过</button>'
      + '<button data-conflict-id="' + esc(f.id) + '" data-decision="overwrite" class="' + (d === 'overwrite' ? 'is-on' : '') + '">覆盖</button>'
      + '<button data-conflict-id="' + esc(f.id) + '" data-decision="auto" class="' + (d === 'auto' ? 'is-on' : '') + '">自动重命名</button>'
      + '</div></div>';
  });
  html += '<div class="conflict-foot">';
  if (!filtered.length) html += '没有符合条件的冲突';
  else if (filtered.length > 1) {
    html += '<span>筛选结果 ' + filtered.length + ' 项</span><button class="btn btn--sm" data-batch="skip">全部跳过</button>'
      + '<button class="btn btn--sm" data-batch="auto">全部自动重命名</button>';
  } else html += '自动重命名会保留目标文件，给新文件名添加序号。';
  html += pageControls(state.conflictPage, pages) + '</div>';
  el.innerHTML = html;
  const filter = $('.conflict-filter', el);
  filter.value = state.conflictKind;
  filter.onchange = () => {
    state.conflictKind = filter.value;
    state.conflictPage = 0;
    renderConflicts();
  };
  $$('[data-page]', el).forEach((btn) => {
    btn.onclick = () => { state.conflictPage = +btn.dataset.page; renderConflicts(); };
  });
  $$('[data-batch]', el).forEach((btn) => {
    btn.onclick = () => {
      filtered.forEach((f) => { state.decisions[f.id] = btn.dataset.batch; });
      renderConflicts();
      renderCost();
      renderRuleBar();
    };
  });
  $$('[data-decision]', el).forEach((btn) => {
    btn.addEventListener('click', () => {
      state.decisions[btn.dataset.conflictId] = btn.dataset.decision;
      renderConflicts();
      renderCost();
      renderRuleBar();
    });
  });
}

// ---------- 渲染：代价条 ----------

// 计划摘要含跳过项，执行确认要把尚未提交给引擎的逐项选择也算进去。
function executionTotals() {
  let moved = 0, bytes = 0;
  const roots = new Set();
  for (const item of state.plan.items) {
    const skip = item.conflict ? decisionOf(planItemToFile(item)) === 'skip' : item.skip;
    if (skip || item.action === 'skip') continue;
    moved++;
    bytes += item.bytes;
    roots.add(rootForTarget(item.target));
  }
  const mainOnly = roots.size === 1 && roots.has(stripTrailingSep(state.destination));
  const rate = mainOnly ? rateFor(state.dstDriver?.kind) : 0;
  return { moved, bytes, roots: [...roots], mainOnly, secs: rate ? Math.ceil(moved / rate) : null };
}

function renderCost() {
  if (!state.plan) return;
  const { moved, bytes, roots, mainOnly, secs: etaSec } = executionTotals();
  const dstKind = state.dstDriver?.kind;
  const network = mainOnly && ['cloud_mount', 'network_share'].includes(dstKind);
  $('#costBar').classList.toggle('via-network', network);
  for (const icon of $$('.costbar-icon use, .confirm-icon use')) {
    icon.setAttribute('href', mainOnly ? '#' + badgeIcon(dstKind) : '#i-folder');
  }

  const main = $('#costMain');
  if (main) {
    main.innerHTML = '将' + (state.mode === 'move' ? '移动' : '复制') + ' <span class="num">' + moved + '</span> 个文件，共 <span class="num">' + fmtBytes(bytes) + '</span>。'
      + (etaSec != null ? '预计 <span class="num">' + fmtSec(etaSec) + '</span>。' : '');
  }
  const sub = $('#costSub');
  if (sub) {
    // 主句已经说了文件数与总量，副句只说「这批文件走不走网络」——
    // 蓝=云盘是全局语义，本地盘不要让用户以为要上传。多目标时不猜测每个根的挂载类型。
    if (!roots.length) sub.textContent = '本次没有可执行的文件';
    else if (roots.length === 1 && !mainOnly) sub.textContent = '分流至 ' + roots[0];
    else if (roots.length > 1) {
      sub.innerHTML = '按文件类型分流到 <span class="num">' + roots.length + '</span> 个目标根（主目标 '
        + (dstKind === 'cloud_mount' ? '<span class="cloud">' + esc(destLabel()) + '</span>' : esc(destLabel())) + '）';
    } else {
      sub.textContent = '写入 ' + destLabel() + (network ? '，需要经网络传输' : '');
    }
  }
}

function rateFor(kind) {
  // 与 docs/05 实测一致：云盘并发 16 约 8.7 文件/秒，保守取 8。
  if (kind === 'cloud_mount') return 8;
  if (kind === 'network_share') return 15;
  if (kind === 'removable') return 12;
  return 200;
}

function renderRuleBar() {
  const list = activeConflicts();
  let auto = 0, skip = 0, over = 0;
  list.forEach((f) => {
    const d = decisionOf(f);
    if (d === 'auto') auto++; else if (d === 'skip') skip++; else over++;
  });
  const pName = $('#planRuleName');
  if (pName) pName.textContent = state.configName;
  const el = $('#planConfSummary');
  el.classList.toggle('no-conflicts', !list.length);
  if (el) el.textContent = list.length ? ('自动重命名 ' + auto + ' · 跳过 ' + skip + (over ? ' · 覆盖 ' + over : '')) : '无冲突';

  const treeSub = $('#treeSub');
  // 这里数的是目标结构的顶层分组（设备层可能整层省略或被并入「未分类」），
  // 不是 EXIF 识别到的机型数，别把它写成「N 个设备」。多目标根时先报根数。
  if (treeSub && planRoot) {
    const topGroups = planRoot.virtual
      ? planRoot.children.reduce((n, r) => n + r.children.length, 0)
      : planRoot.children.length;
    treeSub.textContent = (planRoot.virtual ? planRoot.children.length + ' 个目标根 · ' : '')
      + topGroups + ' 个分组 · ' + planRoot.count + ' 个文件';
  }

  const rootNote = $('#planRootNote');
  if (rootNote) {
    const kind = state.dstDriver ? state.dstDriver.kind : 'unknown';
    const roots = configuredRoots().length;
    if (roots > 1) {
      rootNote.innerHTML = '<svg class="ico ico--sm"><use href="#i-folder"/></svg>按文件类型分流到 ' + roots + ' 个目标根，主目标 ' + esc(destLabel());
    } else {
      rootNote.innerHTML = '<svg class="ico ico--sm"><use href="#' + badgeIcon(kind) + '"/></svg>'
        + '目标根目录位于' + esc(destLabel());
    }
  }

  const eyebrow = $('#planEyebrow');
  if (eyebrow && state.plan) {
    eyebrow.textContent = '计划 · ' + state.plan.summary.items + ' 项 · ' + fmtBytes(state.plan.summary.bytes);
  }
}

function renderPlanAll() {
  renderTree();
  renderDetail();
  renderConflicts();
  renderCost();
  renderRuleBar();
}

function setPlan(plan) {
  if (!state.plan || state.plan.created_at !== plan.created_at) {
    state.decisions = {};
    state.conflictPage = 0;
    state.conflictKind = '';
  }
  state.plan = plan;
  state.planLoaded = true;
  const empty = $('#planEmpty');
  if (empty) empty.hidden = true;
  const grid = $('#planGrid');
  if (grid) grid.hidden = false;
  buildPlanTree(plan);
  resetPlanSelection(null);
  renderPlanAll();
}

// ---------- 渲染：执行 ----------

const STATUS_META = {
  ok: { label: '完成', cls: 'status--ok' },
  writing: { label: '写入中', cls: 'status--run' },
  failed: { label: '失败', cls: 'status--fail' },
  verified_failed: { label: '校验失败', cls: 'status--fail' },
  skipped: { label: '已跳过', cls: 'status--skip' },
};

const ERROR_LABEL = {
  src_missing: '源文件不存在',
  same_file: '源文件与目标是同一文件，已阻止操作',
  target_exists: '目标已存在',
  not_found: '文件不存在',
  permission_denied: '权限不足',
  invalid_path: '路径非法',
  invalid_data: '数据损坏',
  io_timeout: '网络超时',
  io_busy: '文件被占用',
  io_error: '读写错误',
  verify_failed: '校验不一致',
  cancelled: '已取消',
  user_skipped: '按计划跳过',
};

function renderExecRows() {
  const el = $('#execRows');
  if (!el) return;
  const rows = state.execTab === 'fail' ? state.failedRows : state.execRows;
  if (!rows.length) {
    el.innerHTML = '<div class="table-empty"><svg class="ico"><use href="#i-check-c"/></svg><span>'
      + (state.execTab === 'fail' ? '没有失败项。' : '还没有执行记录。')
      + '</span></div>';
    return;
  }
  el.innerHTML = rows.slice(0, 200).map((r) => {
    const m = STATUS_META[r.status] || STATUS_META.ok;
    const isFail = r.status === 'failed' || r.status === 'verified_failed';
    const err = r.errorCode ? (ERROR_LABEL[r.errorCode] || r.errorCode) : (isFail ? '—' : '—');
    return '<div class="dtr' + (isFail ? ' is-fail' : '') + '" title="' + esc(r.target) + '">'
      + '<div class="dfile"><svg class="ico"><use href="#i-image"/></svg><span>' + esc(r.name) + '</span></div>'
      + '<span class="status ' + m.cls + '"><span class="dot"></span>' + m.label + '</span>'
      + '<span class="dsize">' + fmtBytes(r.bytes) + '</span>'
      + '<span class="dtime">' + (r.durationMs != null ? (r.durationMs / 1000).toFixed(1) + ' s' : '—') + '</span>'
      + '<span class="derr' + (isFail ? ' is-bad' : '') + '">' + esc(err) + '</span>'
      + '</div>';
  }).join('');
}

function pctValue() {
  return state.total ? (state.processed / state.total) * 100 : 0;
}

function updateExecUi() {
  const pct = pctValue();
  const big = $('#bigPct');
  if (big) big.textContent = pct.toFixed(1);
  const fill = $('#progFill');
  if (fill) fill.style.width = pct + '%';
  const scope = $('#execScope');
  if (scope) scope.textContent = state.total + ' 项 · 处理数据 ' + fmtBytes(state.bytesTotal);
  const ps = $('#progSize');
  if (ps) ps.textContent = fmtBytes(state.bytesDone) + ' / ' + fmtBytes(state.bytesTotal);
  const pc = $('#progCount');
  if (pc) pc.textContent = state.processed + ' / ' + state.total + ' 个文件';
  const sps = $('#statProcessedSub');
  if (sps) sps.textContent = fmtBytes(state.bytesDone) + ' / ' + fmtBytes(state.bytesTotal);

  const sp = $('#statProcessed');
  if (sp) sp.innerHTML = '<b>' + state.processed + '</b><small>/ ' + state.total + '</small>';
  const ss = $('#statSpeed');
  if (ss) ss.textContent = (state.speed || 0).toFixed(1);
  const sr = $('#statRemaining');
  if (sr) sr.textContent = state.eta != null ? fmtSec(state.eta) : '—';
  const sf = $('#statFailed');
  if (sf) sf.textContent = state.failed;
  $('.stat--fail').classList.toggle('has-failures', state.failed > 0);

  const pill = $('#runStatePill');
  if (pill) {
    // 完成、停止与失败必须覆盖默认的运行中配色，避免状态只剩文字区别。
    const m = { idle: ['未开始', ''], running: ['运行中', 'is-run'], done: ['已完成', 'is-done'], stopped: ['已停止', 'is-stopped'], failed: ['执行失败', 'is-failed'] }[state.runState];
    pill.className = 'run-pill ' + m[1];
    const t = $('#runStateText');
    if (t) t.textContent = m[0];
  }

  const destLabel2 = $('#execDestLabel');
  if (destLabel2) {
    const kind = state.dstDriver ? state.dstDriver.kind : 'unknown';
    const ico = badgeIcon(kind);
    const target = configuredRoots().length > 1 ? configuredRoots().length + ' 个目标根' : destLabel();
    destLabel2.innerHTML = '<svg class="ico ico--sm"><use href="#' + ico + '"/></svg>总进度 · 写入 ' + esc(target);
  }
  const lanesText = $('#lanesText');
  if (lanesText) lanesText.innerHTML = '读取 <b>' + (state.concurrency.read || 0) + '</b> 路 · 写入 <b>' + (state.concurrency.write || 0) + '</b> 路';

  const speedSub = $('#statSpeedSub');
  if (speedSub) speedSub.textContent = (state.concurrency.read || 0) + ' 路并发';

  const etaSub = $('#statEtaSub');
  if (etaSub) {
    if (state.eta != null && state.runState === 'running') {
      const t = new Date(Date.now() + state.eta * 1000);
      etaSub.textContent = '预计 ' + t.toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit' }) + ' 完成';
    } else {
      etaSub.textContent = state.runState === 'done' ? '已完成' : '—';
    }
  }

  const failSub = $('#statFailSub');
  if (failSub) failSub.textContent = state.failed ? '重新执行会跳过已完成项' : '没有失败项';

  $('#execTitle').textContent = state.runState === 'done' ? '整理完成' : '执行整理';
  const route = $('#execRoute');
  const src = state.source.length > 1 ? state.source.length + ' 个源目录' : state.source[0] || '源';
  const dest = configuredRoots().length > 1 ? configuredRoots().length + ' 个目标根' : (state.destination || '目标');
  route.textContent = src + ' → ' + dest;
  route.title = route.textContent;
  const st = $('#execState');
  if (st) st.textContent = { idle: '等待执行', running: '正在写入', done: '全部完成', stopped: '已停止', failed: '执行中断，可重新执行续跑' }[state.runState] || '';

  // 并发 8 路时没有单一「当前文件」。改成显示最近完成的 6 个。
  const cf = $('#currentFile');
  if (cf) cf.hidden = state.execRows.length === 0;
  const recent = state.execRows.slice(0, 6);
  const line = $('#recentLine');
  if (line) {
    if (recent.length) {
      const last = recent[0];
      line.innerHTML = '<span>' + esc(last.name) + '</span>'
        + '<span class="cloud">' + (STATUS_META[last.status] || STATUS_META.failed).label + '</span>';
    } else {
      line.textContent = '—';
    }
  }
  const sub = $('#recentSub');
  if (sub) {
    const ok = state.processed;
    const failed = state.failed;
    sub.textContent = '并发 ' + (state.concurrency.read || 0) + ' 路 · 已完成 ' + ok + ' 个'
      + (failed ? ' · 失败 ' + failed + ' 个' : '');
  }
  const strip = $('#recentStrip');
  if (strip) {
    strip.innerHTML = recent.map((r) => {
      const bad = r.status === 'failed' || r.status === 'verified_failed';
      const ico = bad ? 'i-x' : 'i-check';
      const dur = r.durationMs != null ? (r.durationMs / 1000).toFixed(1) + 's' : '';
      return '<span class="recent-chip' + (bad ? ' is-fail' : '') + '" title="' + esc(r.target) + '">'
        + '<svg class="ico"><use href="#' + ico + '"/></svg>'
        + esc(r.name.length > 18 ? r.name.slice(0, 16) + '…' : r.name)
        + (dur ? ' ' + dur : '') + '</span>';
    }).join('');
  }

  const foot = $('#execFoot');
  if (foot) {
    foot.textContent = state.failed
      ? '失败是单个文件的写入结果，不代表整个任务失败。已完成 ' + state.processed + ' 个文件不受影响。'
      : '失败是单个文件的写入结果，不代表整个任务失败。';
  }

  const stopBtn = $('#stopBtn');
  if (stopBtn) stopBtn.disabled = !state.running;
}

function updateExecTabs() {
  const ft = $('#execFailTab');
  if (ft) ft.textContent = state.failed;
  const retry = $('#retryBtn');
  if (retry) retry.disabled = state.failed === 0;
  const allTab = $('[data-exec-tab="all"] .count');
  if (allTab) allTab.textContent = state.total;
  const hint = $('#execTableHint');
  if (hint) hint.textContent = state.execTab === 'fail'
    ? (state.failed ? state.failed + ' 个失败' : '没有失败')
    : (state.execRows.length ? '显示最近 ' + Math.min(state.execRows.length, 200) + ' 条' : '暂无记录');
  $$('.tab[data-exec-tab]').forEach((t) => t.classList.toggle('is-on', t.dataset.execTab === state.execTab));
}

function renderExec() {
  updateExecUi();
  renderExecRows();
  updateExecTabs();
}

function updateTaskbar() {
  const bar = $('#taskbar');
  if (!bar) return;
  const visible = state.running || state.runState === 'done' || state.runState === 'stopped' || state.runState === 'failed';
  bar.hidden = !visible;
  app.classList.toggle('has-task', visible);
  bar.dataset.state = state.runState;
  $('#navLive').hidden = !state.running;
  if (!visible) return;

  const pct = pctValue();
  $('#tbFill').style.width = pct + '%';
  $('#tbPct').textContent = pct.toFixed(1) + '%';
  $('#tbState').textContent = { running: '执行中', done: '已完成', stopped: '已停止', failed: '执行失败' }[state.runState] || '执行中';
  $('#tbMeta').textContent = state.processed + ' / ' + state.total + ' · ' + fmtBytes(state.bytesDone)
    + ' · 剩余 ' + (state.eta != null ? fmtSec(state.eta) : '—') + ' · ' + state.failed + ' 失败';
}

// ---------- 渲染：去重 ----------

function renderDedupe() {
  const stats = state.dedupeTiers.stats || null;
  const start = $('#dedupeStart');
  start.hidden = !!stats;
  for (const panel of $$('.reclaim-grid, .phases-card, .dedupe-split')) panel.hidden = !stats;
  $('#dedupeRescan').hidden = !stats;
  const begin = $('#dedupeStartBtn');
  begin.disabled = state.dedupeRunning || state.dedupeMoving || !state.source.length;
  begin.innerHTML = state.dedupeRunning
    ? '<span class="spin"></span>正在查找…'
    : '<svg class="ico"><use href="#i-search"/></svg>开始查找';
  $('#dedupeSource').textContent = state.source.join('、') || '请先到「整理照片」选择源文件夹';
  const confirmed = stats ? stats.reclaimable_bytes : 0;
  const potential = stats ? stats.potential_bytes : 0;

  const parts = (b) => {
    if (!b) return ['0', 'B'];
    const u = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
    let v = b, i = 0;
    while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; }
    return [i === 0 ? String(v) : v.toFixed(v >= 100 ? 0 : 2), u[i]];
  };

  // 两个大数字
  const cEl = $('#dedupeConfirmed');
  if (cEl) {
    const [v, u] = parts(confirmed);
    cEl.innerHTML = v + '<small>' + u + '</small>';
  }
  const cNote = $('#dedupeConfirmedNote');
  if (cNote) {
    cNote.textContent = state.dedupeRunning ? '正在核对文件'
      : (!stats ? '尚未运行去重' : stats.tier3_groups + ' 组完全重复 · 全量哈希一致');
  }
  const pEl = $('#dedupePotential');
  if (pEl) {
    const [v, u] = parts(potential);
    pEl.innerHTML = v + '<small>' + u + '</small>';
  }
  const pNote = $('#dedupePotentialNote');
  if (pNote) {
    pNote.textContent = '当前阶段的重复候选估算，不含相似图';
  }

  // 条带与漏斗
  const barL = $('#dedupeBarLeft');
  if (barL) barL.textContent = fmtBytes(confirmed) + ' 已确认（' + (potential ? (confirmed / potential * 100).toFixed(1) : '0.0') + '%）';
  const barR = $('#dedupeBarRight');
  if (barR) barR.textContent = fmtBytes(potential) + ' 理论上限';
  const bar = $('#dedupeBar');
  if (bar) {
    bar.setAttribute('aria-label', '确认可回收 ' + fmtBytes(confirmed) + '，潜在上限 ' + fmtBytes(potential));
    $('.marker', bar).style.left = (potential ? Math.min(100, confirmed / potential * 100) : 0) + '%';
  }

  const t1 = state.dedupeTiers[1] || { groups: 0, bytes: 0 };
  const t2 = state.dedupeTiers[2] || { groups: 0, bytes: 0 };
  const t3 = state.dedupeTiers[3] || { groups: 0, bytes: 0 };
  // 漏斗说「每一级剩下几组」，不是字节数：大小分组阶段的读取量恒为 0，
  // 显示 0 B 会被误读成「没扫到东西」。
  const f1 = $('#funnel1');
  if (f1) f1.textContent = '大小分组 ' + (stats ? stats.tier1_groups : '—') + ' 组';
  const f2 = $('#funnel2');
  if (f2) f2.textContent = '采样后 ' + (stats ? stats.tier2_groups : '—') + ' 组';
  const f3 = $('#funnel3');
  if (f3) f3.textContent = '全量校验 ' + (stats ? stats.tier3_groups : '—') + ' 组';
  const fn = $('#funnelNote');
  if (fn) {
    fn.textContent = stats
      ? '可回收 ' + fmtBytes(confirmed) + ' · 候选 ' + stats.duplicate_files + ' 个'
      : '尚未运行';
  }

  // 侧栏统计
  const idx = $('#dedupeIndexBadge');
  if (idx) idx.textContent = '索引 ' + (state.indexed || 0).toLocaleString() + ' 个文件';
  const scope = $('#dedupeScope');
  if (scope) scope.textContent = stats ? stats.files_scanned.toLocaleString() : '—';
  const rd = $('#dedupeRead');
  if (rd) rd.textContent = stats ? fmtBytes(stats.bytes_read) : '—';
  const dur = $('#dedupeDuration');
  if (dur) dur.textContent = stats ? fmtSec(Math.round(stats.duration_ms / 1000)) : '—';
  const cand = $('#dedupeCandidates');
  if (cand) cand.textContent = stats ? stats.similar_groups + ' 组' : '—';
  const cg = $('#dedupeConfirmedGroups');
  if (cg) cg.textContent = stats ? stats.tier3_groups + ' 组' : '—';
  const sn = $('#dedupeSideNote');
  if (sn) sn.textContent = state.dedupeRunning
    ? '正在按大小、采样与全量哈希逐级核对。'
    : (!stats ? '点击「开始查找」检查源文件夹。'
      : stats.read_failures ? stats.read_failures + ' 个文件读取失败，未计入结果。' : '本次校验完成。');

  // 三阶段卡片
  [1, 2, 3].forEach((t) => {
    const card = $('.phase[data-phase="' + t + '"]');
    if (!card) return;
    const info = state.dedupeTiers[t] || { groups: 0, bytes: 0 };
    const readEl = $('.phase-read', card);
    if (readEl) {
      const [v, u] = parts(info.bytes);
      readEl.innerHTML = v + '<small>' + u + '</small>';
    }
    const meta = $('.phase-meta', card);
    if (meta) meta.textContent = info.groups + ' 组 · 读取 ' + fmtBytes(info.bytes);
    // 只有真的跑到这一级才算完成：阶段事件没到就不显示「完成」。
    const stateEl = $('.phase-state', card);
    if (stateEl) {
      stateEl.innerHTML = info.bytes || info.groups
        ? '<svg class="ico"><use href="#i-check"/></svg>完成'
        : '';
    }
    // 完成状态按「这一级真的跑过」判定：tier1 不读字节，
    // 用 bytes 判断会把它永远标成未完成。
    const ran = t === 1 ? !!stats : (info.groups > 0 || info.bytes > 0 || (stats && t <= 2));
    card.classList.toggle('is-done', state.dedupeDone && ran);
  });

  // 阶段占比
  const totalRead = t1.bytes + t2.bytes + t3.bytes;
  const shareText = (b, note) => {
    const pct = totalRead > 0 ? (b / totalRead * 100) : 0;
    return '占读取量 ' + pct.toFixed(1) + '% · ' + note;
  };
  const sh1 = $('#phaseShare1');
  if (sh1) sh1.textContent = shareText(t1.bytes, '只比对元数据');
  const sh2 = $('#phaseShare2');
  if (sh2) sh2.textContent = shareText(t2.bytes, '头、中、尾每段最多 64 KiB');
  const sh3 = $('#phaseShare3');
  if (sh3) sh3.textContent = shareText(t3.bytes, (stats ? stats.tier3_groups : 0) + ' 组完全重复');

  const doneBadge = $('#dedupeDoneBadge');
  if (doneBadge) doneBadge.hidden = !state.dedupeDone;
  const dedupeAction = $('#dedupeRescan');
  if (dedupeAction) dedupeAction.disabled = state.dedupeRunning || state.dedupeMoving;
  const dedupeActionLabel = $('#dedupeRescanLabel');
  if (dedupeActionLabel) dedupeActionLabel.textContent = state.dedupeRunning ? '正在去重' : (state.dedupeDone ? '重新查找' : '开始查找');
  const similarityToggle = $('#similarityToggle');
  if (similarityToggle) similarityToggle.disabled = state.dedupeRunning;
  const similarityThreshold = $('#similarityThreshold');
  if (similarityThreshold) similarityThreshold.disabled = state.dedupeRunning;

  const auto = $('#autoSelectLabel');
  const autoBtn = $('#autoSelectBtn');
  const autoN = state.dedupeGroups.reduce((acc, g) => acc + (g.tier === 3 ? g.files.filter((f) => !f.keep && !state.dupMoved.has(f.path)).length : 0), 0);
  if (auto) auto.textContent = autoN ? ('按建议勾选 ' + autoN + ' 张') : '按建议勾选';
  if (autoBtn) autoBtn.disabled = autoN === 0;

  // 相似图统计（仅启用时显示）
  const simNote = $('#similarNote');
  if (simNote) {
    if (state.similarStats && state.similarStats.groups > 0) {
      simNote.hidden = false;
      simNote.innerHTML = '<svg class="ico"><use href="#i-copy"/></svg>'
        + '<span><b>相似图 ' + state.similarStats.groups + ' 组 · ' + state.similarStats.files + ' 个文件 · '
        + fmtBytes(state.similarStats.bytes) + '</b>'
        + '  这些不是字节相同的文件，而是画面几乎一样（重新压缩或缩放）。删哪张需要你自己判断，'
        + '所以不计入「确认可回收」。</span>';
    } else {
      simNote.hidden = true;
    }
  }

  const cap = $('#phaseCaption');
  const capSep = cap && cap.parentElement ? cap.parentElement.querySelector('.sep') : null;
  if (capSep) capSep.hidden = !stats;
  if (cap && stats) {
    const total = t1.bytes + t2.bytes + t3.bytes || 1;
    const pct = Math.round((t3.bytes / total) * 100);
    cap.textContent = '累计读取 ' + fmtBytes(stats.bytes_read) + ' · ' + pct + '% 集中在第三阶段';
  }

  // 分组卡片
  const pageSize = 12;
  const pages = Math.ceil(state.dedupeGroups.length / pageSize);
  state.groupPage = Math.min(state.groupPage, Math.max(0, pages - 1));
  const pager = $('#dupPages');
  if (pager) {
    pager.innerHTML = pageControls(state.groupPage, pages);
    $$('[data-page]', pager).forEach((btn) => {
      btn.onclick = () => { state.groupPage = +btn.dataset.page; renderDedupe(); };
    });
  }
  const wrap = $('#dupGroups');
  if (wrap) {
    if (!state.dedupeGroups.length) {
      const emptyTitle = state.dedupeRunning ? '正在分析文件' : (state.dedupeDone ? '没有确认的重复文件' : '还没有运行去重');
      const emptyNote = state.dedupeRunning
        ? '先按大小筛选，再对候选计算哈希。'
        : (state.dedupeDone ? '所有同大小文件的采样哈希与全量哈希都不相同。' : '点击「开始查找」检查源文件夹。');
      wrap.innerHTML = '<div class="q-empty" style="grid-column:1/-1"><svg class="ico"><use href="#i-copy"/></svg><b>'
        + emptyTitle + '</b><span>' + emptyNote + '</span></div>';
    } else {
      const offset = state.groupPage * pageSize;
      wrap.innerHTML = state.dedupeGroups.slice(offset, offset + pageSize).map((g) => {
        const files = g.files.filter((f) => !state.dupMoved.has(f.path));
        if (!files.length) return '';
        const isSimilar = g.tier === 4;
        const title = isSimilar
          ? '相似组 ' + g.group_id + (g.max_distance != null ? ' · 距离 ' + g.max_distance : '')
          : '候选组 ' + g.group_id;
        const badge = isSimilar
          ? '<span class="dup-tag is-similar">相似 · 需人工确认</span>'
          : '<span class="dup-tag">完全重复</span>';
        // 用 app.css 里现成的 dup-head / thumbs / thumb / caption 一套。
        // 之前生成的 dup-grid / dup-thumb 样式表里没有定义，缩略图会排成一列。
        return '<section class="dup-group card' + (isSimilar ? ' is-similar' : '') + '" data-count="' + files.length + '">'
          + '<header class="dup-head"><span class="dup-title">' + title + '</span>' + badge
          + '<span class="dup-meta">' + files.length + (isSimilar ? ' 个文件 · 待复核 ' : ' 个文件 · 可回收 ') + fmtBytes(g.reclaimable) + '</span></header>'
          + '<div class="thumbs">' + files.map((f) => {
            const checked = state.reviewChecks.has(f.path);
            const name = f.path.split(String.fromCharCode(92)).pop();
            const cmp = state.dedupeCompare.includes(f.path);
            return '<div class="thumb' + (f.keep ? ' is-keeper' : '') + (cmp ? ' is-cmp' : '') + '">'
              + '<button class="thumb-hit" type="button" data-cmp="' + esc(f.path) + '" aria-pressed="' + cmp + '" title="加入对比">'
              + '<div class="thumb-img"><img src="' + API.preview(f.path) + '" alt="" loading="lazy" onerror="this.style.opacity=0">'
              + (f.keep ? '<span class="keep-tag"><svg class="ico"><use href="#i-check"/></svg>建议保留</span>' : '')
              + '</div></button>'
              + '<div class="thumb-check' + (checked ? ' is-on' : '') + '" role="checkbox" tabindex="0" aria-checked="' + checked + '"'
              + ' data-dup-check="' + esc(f.path) + '" aria-disabled="' + f.keep + '" aria-label="选择 ' + esc(name) + '"></div>'
              + '<div class="caption"><span class="cap-name" title="' + esc(f.path) + '">' + esc(name) + '</span>'
              + '<span class="cap-meta">' + fmtBytes(f.bytes) + (f.w ? ' · ' + f.w + '×' + f.h : '') + '</span></div></div>';
          }).join('') + '</div></section>';
      }).join('');
    }
    $$('[data-dup-check]').forEach((cb) => {
      const toggle = () => {
        if (cb.getAttribute('aria-disabled') === 'true') {
          toast('建议保留项不能移入隔离区；如需更换保留项，请先重新评估这一组', 'info');
          return;
        }
        const p = cb.dataset.dupCheck;
        if (state.reviewChecks.has(p)) state.reviewChecks.delete(p);
        else state.reviewChecks.add(p);
        const on = state.reviewChecks.has(p);
        cb.classList.toggle('is-on', on);
        cb.setAttribute('aria-checked', String(on));
        updateReviewbar();
      };
      cb.addEventListener('click', toggle);
      cb.addEventListener('keydown', (ev) => {
        if (ev.key === ' ' || ev.key === 'Enter') { ev.preventDefault(); toggle(); }
      });
    });
    // 缩略图点击 = 加入/移出对比（最多两张，第三张顶掉最早的一张）。
    $$('[data-cmp]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const p = btn.dataset.cmp;
        if (state.dedupeCompare.includes(p)) {
          state.dedupeCompare = state.dedupeCompare.filter((x) => x !== p);
        } else if (state.dedupeCompare.length < 2) {
          state.dedupeCompare.push(p);
        } else {
          state.dedupeCompare = [state.dedupeCompare[1], p];
        }
        renderDedupe();
      });
    });
  }

  renderCompare();

  const nb = $('#navDupCount');
  if (nb) { nb.hidden = !state.dedupeDone; nb.textContent = state.dedupeGroups.length; }
  const meta = $('#dupGroupMeta');
  if (meta) meta.textContent = state.dedupeGroups.length + ' 组 · ' + state.dedupeGroups.reduce((s, g) => s + g.files.length, 0) + ' 个文件';
  updateReviewbar();
}

function updateReviewbar() {
  const bar = $('#reviewbar');
  if (!bar) return;
  const picked = state.dedupeGroups.flatMap((g) => g.files.map((f) => ({ ...f, tier: g.tier })))
    .filter((f) => state.reviewChecks.has(f.path) && !f.keep && !state.dupMoved.has(f.path));
  const n = picked.length;
  bar.hidden = n === 0;
  const c = $('#rvCount');
  if (c) c.textContent = n + ' 项';
  const similar = picked.filter((f) => f.tier === 4).length;
  const note = $('#rvNote');
  if (note) {
    note.textContent = '共 ' + fmtBytes(picked.reduce((s, f) => s + f.bytes, 0))
      + ' · 移入隔离区后可恢复' + (similar ? ' · 含 ' + similar + ' 个相似图候选' : '');
  }
  const move = $('#rvMove');
  if (move) {
    move.disabled = n === 0 || state.dedupeMoving;
    move.textContent = state.dedupeMoving ? '正在移入…' : '移入隔离区';
  }
}

function renderCompare() {
  const imgs = $('#cmpImgs');
  if (!imgs) return;
  const all = state.dedupeGroups.flatMap((g) => g.files);
  const picked = state.dedupeCompare.map((p) => all.find((f) => f.path === p)).filter(Boolean);
  const cnt = $('#cmpCount');
  if (cnt) cnt.textContent = picked.length + ' 张';

  imgs.innerHTML = [0, 1].map((i) => {
    const f = picked[i];
    if (!f) {
      return '<div class="cmp-slot"><span class="empty">' + (i === 0 ? '点缩略图加入对比' : '再选一张对比') + '</span></div>';
    }
    return '<div class="cmp-slot"><span class="idx">' + (i + 1) + '</span>'
      + '<img src="' + API.preview(f.path) + '" alt="" onerror="this.style.opacity=0"></div>';
  }).join('');

  const table = $('#cmpTable');
  if (table) {
    if (picked.length < 2) {
      table.innerHTML = '';
    } else {
      const [a, b] = picked;
      const rows = [
        ['大小', fmtBytes(a.bytes), fmtBytes(b.bytes), a.bytes === b.bytes],
        ['尺寸', a.w ? a.w + '×' + a.h : '—', b.w ? b.w + '×' + b.h : '—', a.w === b.w && a.h === b.h],
      ];
      table.innerHTML = '<tr><th></th><th>1</th><th>2</th></tr>' + rows.map(([k, x, y, same]) =>
        '<tr><td>' + k + '</td><td' + (same ? '' : ' class="cwarn"') + '>' + x + '</td>'
        + '<td' + (same ? '' : ' class="cwarn"') + '>' + y + '</td></tr>').join('');
    }
  }

  const paths = $('#cmpPaths');
  if (paths) {
    paths.innerHTML = picked.map((f, i) => '<div class="cmp-path" title="' + esc(f.path) + '">'
      + '<span class="idx">' + (i + 1) + '</span>' + esc(f.path) + '</div>').join('');
  }

  const verdict = $('#cmpVerdict');
  if (verdict) {
    const span = verdict.querySelector('span');
    if (picked.length < 2) {
      verdict.hidden = true;
    } else {
      verdict.hidden = false;
      const same = picked[0].bytes === picked[1].bytes;
      if (span) {
        span.textContent = same
          ? '字节数相同。是否为同一张照片要看下方的完整对比：内容一致才算完全重复，尺寸或压缩不同则属于相似。'
          : '字节数不同，这两张不是完全重复。可能是同一张照片的不同压缩版本，需要人工判断保留哪张。';
      }
    }
  }

  const clear = $('#cmpClear');
  if (clear) clear.disabled = !picked.length;
}

// ---------- 渲染：隔离区 ----------

function daysLeft(entry) {
  const exp = entry.expires_at * 1000;
  return Math.ceil((exp - Date.now()) / 86400000);
}

function renderQuarantine() {
  const list = $('#qList');
  if (!list) return;

  const all = state.trash.slice().sort((a, b) => (a.moved_at < b.moved_at ? 1 : -1));
  const expired = all.filter((i) => daysLeft(i) < 0);
  const active = all.length - expired.length;
  const totalBytes = all.reduce((s, i) => s + i.bytes, 0);

  const tab = state.quarantineTab;
  const filtered = all.filter((i) => (tab === 'all' ? true : tab === 'active' ? daysLeft(i) >= 0 : daysLeft(i) < 0));

  const groups = [];
  filtered.forEach((item) => {
    const date = item.moved_at.slice(0, 10);
    let g = groups.find((x) => x.date === date);
    if (!g) { g = { date, items: [] }; groups.push(g); }
    g.items.push(item);
  });

  let html = '';
  groups.forEach((g) => {
    g.items.sort((a, b) => daysLeft(a) - daysLeft(b));
    const size = g.items.reduce((s, i) => s + i.bytes, 0);
    const earliest = g.items[0];
    html += '<div class="q-group-head"><span class="date">' + g.date + '</span>'
      + '<span class="dot"></span><span>' + g.items.length + ' 项</span>'
      + '<span class="dot"></span><span class="mono">' + fmtBytes(size) + '</span>'
      + '<span class="expiry">' + (g.items.every((i) => daysLeft(i) < 0) ? '已过期 · 等待清理' : earliest.expires_at ? new Date(earliest.expires_at * 1000).toLocaleDateString('zh-CN') + ' 最早到期' : '') + '</span></div>';

    g.items.forEach((item) => {
      const dl = daysLeft(item);
      const isExp = dl < 0;
      const soon = !isExp && dl <= 14;
      const checked = state.qChecked.has(item.stored);
      const pill = isExp
        ? '<span class="pill is-expired">已过期 ' + Math.abs(dl) + ' 天</span>'
        : '<span class="pill' + (soon ? ' is-soon' : '') + '">' + (dl === 0 ? '今天到期' : dl + ' 天后到期') + '</span>';
      const name = item.original.split('\\').pop();
      html += '<div class="q-row' + (checked ? ' is-checked' : '') + '">'
        + '<label class="check"><input type="checkbox" data-qcheck="' + esc(item.stored) + '"' + (checked ? ' checked' : '') + ' aria-label="选择 ' + esc(name) + '"></label>'
        + '<span class="q-thumb"><img src="' + API.preview(item.stored) + '" alt="" loading="lazy" onerror="this.style.visibility=\'hidden\'"></span>'
        + '<div class="q-main"><div class="q-name" title="' + esc(name) + '">' + esc(name) + '</div>'
        + '<div class="q-path" title="' + esc(item.original) + '">' + esc(item.original) + '</div></div>'
        + '<span class="q-size">' + fmtBytes(item.bytes) + '</span>'
        + '<div class="q-exp">' + pill + '<div class="sub">' + (item.expires_at ? new Date(item.expires_at * 1000).toLocaleDateString('zh-CN') : '—') + '</div></div>'
        + '<div class="q-row-actions">'
        + '<button data-qrestore="' + esc(item.stored) + '" title="恢复到原路径"><svg class="ico"><use href="#i-restore"/></svg>恢复</button>'
        + '<button class="danger" data-qdelete="' + esc(item.stored) + '" title="彻底删除，不可撤销"><svg class="ico"><use href="#i-trash"/></svg>删除</button>'
        + '</div></div>';
    });
  });

  if (!html) {
    html = '<div class="q-empty"><svg class="ico"><use href="#i-archive"/></svg><b>这里没有文件</b>'
      + '<span>' + (tab === 'expired' ? '没有过期文件，暂时无需清理。' : '移入隔离区的文件会出现在这里，清理前可以恢复。') + '</span></div>';
  }
  list.innerHTML = html;
  $$('[data-qcheck]', list).forEach((cb) => {
    cb.addEventListener('change', () => {
      if (cb.checked) state.qChecked.add(cb.dataset.qcheck);
      else state.qChecked.delete(cb.dataset.qcheck);
      updateQbar();
    });
  });

  // 单行操作每渲染一次绑一次：之前放在 updateQbar 里，每次勾选都会
  // 重复绑定，同一个按钮点一次会发多个请求。
  $$('[data-qrestore]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      try {
        await API.trashRestore(btn.dataset.qrestore);
        toast('已恢复到原路径', 'success');
        await loadTrash();
      } catch (e) { toast('恢复失败: ' + e.message, 'danger'); }
    });
  });
  $$('[data-qdelete]').forEach((btn) => {
    btn.addEventListener('click', () => {
      openDialog({
        title: '彻底删除这个文件？',
        body: '文件将永久删除，无法恢复。',
        ok: '彻底删除',
        onOk: async () => {
          try {
            await API.trashPurge(btn.dataset.qdelete);
            toast('已彻底删除', 'warn');
            await loadTrash();
          } catch (e) { toast('删除失败: ' + e.message, 'danger'); }
        },
      });
    });
  });

  const qTotal = $('#qTotal');
  if (qTotal) qTotal.innerHTML = fmtBytes(totalBytes).replace(/ (B|KB|MB|GB|TB)$/, '<small>$1</small>');
  const retainText = $('#qRetainText');
  if (retainText) retainText.textContent = (state.trashRetain ?? 30) + ' 天保留期 · 到期后可手动清理';
  const rootBadge = $('#qRootBadge');
  if (rootBadge) {
    const kind = state.dstDriver ? state.dstDriver.kind : 'unknown';
    const ico = kind === 'cloud_mount' ? 'i-cloud' : 'i-archive';
    rootBadge.className = 'badge ' + badgeClass(kind);
    // 路径直接取 /api/trash 的 root：手拼字符串会被 JS 当成转义序列（\t 是制表符）。
    const rootPath = state.trashRoot || ((state.destination || '') + '\\.photosmith\\trash');
    rootBadge.innerHTML = '<svg class="ico"><use href="#' + ico + '"/></svg>' + '<span>' + esc(rootPath) + '</span>';
    rootBadge.title = rootPath;
  }

  const qEarliest = $('#qEarliest');
  if (qEarliest) {
    if (!all.length) {
      qEarliest.textContent = '隔离区为空 · 无到期文件';
    } else {
      const soonest = all.map((i) => daysLeft(i)).sort((a, b) => a - b)[0];
      qEarliest.textContent = expired.length
        ? '已过期 ' + expired.length + ' 个 · 最早 ' + Math.abs(soonest) + ' 天前到期'
        : '最早 ' + soonest + ' 天后到期';
    }
  }

  const setCount = (sel, n) => { const el = $(sel); if (el) el.textContent = n; };
  setCount('#qTabAll', all.length);
  setCount('#qTabActive', active);
  setCount('#qTabExpired', expired.length);
  setCount('#clearExpiredCount', expired.length);
  const qb = $('#qBadge');
  if (qb) { qb.hidden = all.length === 0; qb.textContent = all.length; }
  setCount('#qBadge', all.length);
  $$('.q-tab').forEach((t) => t.classList.toggle('is-on', t.dataset.qtab === tab));

  const clearBtn = $('#clearExpired');
  if (clearBtn) clearBtn.disabled = expired.length === 0;

  updateQbar();
}

function updateQbar() {
  const bar = $('#qbar');
  if (!bar) return;
  const ids = Array.from(state.qChecked).filter((id) => state.trash.some((i) => i.stored === id));
  state.qChecked = new Set(ids);
  bar.hidden = ids.length === 0;
  if (!ids.length) return;
  const items = ids.map((id) => state.trash.find((i) => i.stored === id)).filter(Boolean);
  const c = $('#qbarCount');
  if (c) c.textContent = '已选 ' + items.length + ' 项';
  const n = $('#qbarNote');
  if (n) n.textContent = '共 ' + fmtBytes(items.reduce((s, i) => s + i.bytes, 0)) + ' · 恢复后回到原路径，删除不可撤销';

}

// ---------- 规则编辑器 ----------

let editor = {
  directories: [], filename: [], autoExt: false, tokens: [], template: '{original}', presetId: '',
  active: { kind: 'linear', insert: 0 }, selection: null, editingText: null, drag: null,
  undo: [], redo: [], previewCollapsed: new Set(), previewDirs: [], previewResult: null,
  previewStale: true, previewError: '', previewSeq: 0, previewTimer: null,
};
const PATH_SEP = String.fromCharCode(92);
const DATE_ATOMS = new Set(['{yyyy}', '{MM}', '{dd}']);
const TIME_ATOMS = new Set(['{HH}', '{mm}', '{ss}']);
const IDENTITY_ATOMS = new Set(['{original}', '{stem}', ...DATE_ATOMS, ...TIME_ATOMS]);

function atomPart(token) { return { kind: 'atom', token }; }
function textPart(text) { return { kind: 'text', text }; }
function expandAtom(token) {
  if (token === '{MMdd}') return ['{MM}', '{dd}'];
  if (token === '{yyyyMMdd}') return ['{yyyy}', '{MM}', '{dd}'];
  if (token === '{HHmmss}') return ['{HH}', '{mm}', '{ss}'];
  return [token];
}
function parseParts(template) {
  const parts = [];
  let literal = '';
  const flush = () => {
    if (literal) parts.push(textPart(literal));
    literal = '';
  };
  let i = 0;
  while (i < template.length) {
    if (template[i] !== '{') { literal += template[i]; i += 1; continue; }
    const end = template.indexOf('}', i + 1);
    if (end < 0) { literal += template.slice(i); break; }
    const token = template.slice(i, end + 1);
    const expanded = expandAtom(token);
    if (expanded.some((t) => !ATOM_MAP[t])) {
      literal += token;
      i = end + 1;
      continue;
    }
    flush();
    expanded.forEach((t) => parts.push(atomPart(t)));
    i = end + 1;
  }
  flush();
  return parts;
}
function hasFixedExtension(template) {
  const dot = template.lastIndexOf('.');
  return dot > template.lastIndexOf('}') && dot < template.length - 1;
}
function parseFilename(template) {
  const value = template || '{original}';
  const hasOriginal = value.includes('{original}');
  const hasExt = value.includes('{ext}');
  let core = value;
  let autoExt = false;
  if (!hasOriginal && value.endsWith('.{ext}')) {
    core = value.slice(0, -6);
    autoExt = true;
  } else if (!hasOriginal && !hasExt && !hasFixedExtension(value)) {
    autoExt = true;
  }
  return { parts: parseParts(core), autoExt };
}
function partsToTemplate(parts) {
  return parts.map((part) => part.kind === 'atom' ? part.token : part.text).join('');
}
function syncEditorRule() {
  editor.tokens = editor.directories.map(partsToTemplate);
  editor.template = partsToTemplate(editor.filename) + (editor.autoExt ? '.{ext}' : '');
}
function resetEditor(directories, filename, presetId) {
  clearTimeout(editor.previewTimer);
  editor.previewSeq += 1;
  editor.directories = directories.map(parseParts);
  const parsed = parseFilename(filename);
  editor.filename = parsed.parts;
  editor.autoExt = parsed.autoExt;
  editor.presetId = presetId || 'custom';
  editor.active = { kind: 'linear', insert: linearItems().length };
  editor.selection = null;
  editor.editingText = null;
  editor.drag = null;
  editor.undo = [];
  editor.redo = [];
  editor.previewCollapsed = new Set();
  editor.previewDirs = [];
  editor.previewResult = null;
  editor.previewStale = true;
  editor.previewError = '';
  syncEditorRule();
}
function ruleSnapshot() {
  return JSON.stringify({ directories: editor.directories, filename: editor.filename, autoExt: editor.autoExt });
}
function restoreRuleSnapshot(raw) {
  const value = JSON.parse(raw);
  editor.directories = value.directories;
  editor.filename = value.filename;
  editor.autoExt = value.autoExt;
  const requestedInsert = editor.active && Number.isFinite(editor.active.insert) ? editor.active.insert : linearItems().length;
  editor.active = { kind: 'linear', insert: Math.max(0, Math.min(requestedInsert, linearItems().length)) };
  editor.selection = null;
  editor.editingText = null;
  editor.previewStale = true;
  syncEditorRule();
}
function mutateRule(fn) {
  editor.undo.push(ruleSnapshot());
  if (editor.undo.length > 50) editor.undo.shift();
  editor.redo = [];
  fn();
  editor.previewStale = true;
  syncEditorRule();
  markCustom();
  renderBuilder();
  renderTray();
  schedulePreview();
}
function undoRule() {
  if (!editor.undo.length) return;
  editor.redo.push(ruleSnapshot());
  restoreRuleSnapshot(editor.undo.pop());
  markCustom();
  renderBuilder();
  renderTray();
  schedulePreview();
}
function redoRule() {
  if (!editor.redo.length) return;
  editor.undo.push(ruleSnapshot());
  restoreRuleSnapshot(editor.redo.pop());
  markCustom();
  renderBuilder();
  renderTray();
  schedulePreview();
}
function slashPart() { return { kind: 'slash', text: '/' }; }
function linearItems() {
  const items = [];
  editor.directories.forEach((parts) => {
    items.push(...parts, slashPart());
  });
  items.push(...editor.filename);
  if (editor.autoExt) items.push(textPart('.'), atomPart('{ext}'));
  return items;
}
function applyLinearItems(items) {
  const segments = [[]];
  items.forEach((part) => {
    if (part.kind === 'slash') segments.push([]);
    else segments[segments.length - 1].push(part);
  });
  const filename = segments.pop() || [];
  editor.directories = segments;
  const hasExtSuffix = filename.length >= 2
    && filename[filename.length - 1].kind === 'atom'
    && filename[filename.length - 1].token === '{ext}'
    && filename[filename.length - 2].kind === 'text'
    && filename[filename.length - 2].text === '.';
  editor.autoExt = hasExtSuffix;
  editor.filename = hasExtSuffix ? filename.slice(0, -2) : filename;
}
function activeLabel() {
  return '路径位置 ' + (editor.active.insert + 1);
}
function setActive(insert) {
  editor.active = { kind: 'linear', insert: Math.max(0, Math.min(insert, linearItems().length)) };
  renderBuilder();
  renderTray();
}
function insertLinearParts(parts) {
  mutateRule(() => {
    const items = linearItems();
    const at = Math.max(0, Math.min(editor.active.insert ?? items.length, items.length));
    items.splice(at, 0, ...parts);
    applyLinearItems(items);
    editor.selection = { index: at };
    editor.active = { kind: 'linear', insert: at + parts.length };
  });
}
function moveSelectedPart(direction) {
  const selected = editor.selection;
  if (!selected) return;
  const items = linearItems();
  if (!items[selected.index]) return;
  let target = selected.index;
  if (direction === 'left' || direction === 'right') {
    target += direction === 'left' ? -1 : 1;
    if (target < 0 || target >= items.length) return;
  } else if (direction === 'up') {
    target = -1;
    for (let i = selected.index - 1; i >= 0; i -= 1) {
      if (items[i].kind === 'slash') { target = i; break; }
    }
    if (target < 0) return;
  } else {
    target = -1;
    for (let i = selected.index + 1; i < items.length; i += 1) {
      if (items[i].kind === 'slash') { target = i + 1; break; }
    }
    if (target < 0) return;
  }
  mutateRule(() => {
    const [part] = items.splice(selected.index, 1);
    if (target > selected.index) target -= 1;
    items.splice(target, 0, part);
    applyLinearItems(items);
    editor.selection = { index: target };
    editor.active = { kind: 'linear', insert: target + 1 };
  });
}
function dropTokensAt(index) {
  const drag = editor.drag;
  if (!drag) return;
  mutateRule(() => {
    const items = linearItems();
    if (drag.kind === 'new') {
      const parts = drag.parts || drag.tokens.map(atomPart);
      items.splice(index, 0, ...parts);
      applyLinearItems(items);
      editor.selection = { index };
      editor.active = { kind: 'linear', insert: index + parts.length };
    } else if (drag.kind === 'part') {
      const [part] = items.splice(drag.index, 1);
      if (!part) return;
      let to = index;
      if (drag.index < to) to -= 1;
      items.splice(to, 0, part);
      applyLinearItems(items);
      editor.selection = { index: to };
      editor.active = { kind: 'linear', insert: to + 1 };
    }
  });
  editor.drag = null;
}
function partHtml(part, index) {
  const selected = editor.selection && editor.selection.index === index;
  const data = ' data-part-index="' + index + '"';
  const remove = (label) => '<button class="tok-x" type="button" data-part-delete="true" aria-label="移除 ' + esc(label) + '"><svg class="ico"><use href="#i-x"/></svg></button>';
  if (part.kind === 'slash') {
    return '<span class="tok tok--slash' + (selected ? ' is-selected' : '') + '" draggable="true" tabindex="0" role="button"'
      + ' data-part-drag="true" data-part-select="true"' + data + ' title="目录分隔符 · 拖动可改变层级">/' + remove('目录分隔符') + '</span>';
  }
  if (part.kind === 'text') {
    if (editor.editingText && editor.editingText.index === index) {
      return '<input class="segment-text-input" data-text-input="' + index + '" value="' + esc(part.text) + '" aria-label="路径文本元素"' + data + '>';
    }
    return '<span class="tok tok--text' + (selected ? ' is-selected' : '') + '" draggable="true" tabindex="0" role="button"'
      + ' data-part-drag="true" data-text-start="true" data-part-select="true"' + data + ' title="点击选中，双击编辑文本">“' + esc(part.text) + '”'
      + remove('文本 ' + part.text) + '</span>';
  }
  const meta = ATOM_MAP[part.token] || { label: part.token, ico: 'i-file' };
  return '<span class="tok' + (selected ? ' is-selected' : '') + '" draggable="true" tabindex="0" role="button"'
    + ' data-part-drag="true" data-part-select="true"' + data + ' title="' + esc(part.token) + ' · Alt + 方向键移动">'
    + '<svg class="tok-ico"><use href="#' + meta.ico + '"/></svg><span class="tlabel">' + esc(meta.label) + '</span>'
    + remove(meta.label) + '</span>';
}
function renderBuilder() {
  const el = $('#pathDirectories');
  const builder = $('#pathBuilder');
  if (!el || !builder) return;
  syncEditorRule();
  const dest = state.destination || '未设置目标文件夹';
  const items = linearItems();
  const gap = (index) => '<button type="button" class="drop-gap" data-gap-index="' + index + '" aria-label="在路径位置 ' + (index + 1) + ' 插入"></button>';
  let html = '<div class="path-root" title="' + esc(dest) + '"><svg class="ico"><use href="#'
    + badgeIcon(state.dstDriver?.kind) + '"/></svg>' + esc(dest) + '</div>'
    + '<div class="linear-path"><span class="path-root-slash">/</span>' + gap(0);
  items.forEach((part, index) => { html += partHtml(part, index) + gap(index + 1); });
  if (!items.length) html += '<span class="segment-placeholder">从下方添加路径元素</span>';
  html += '</div>';
  el.innerHTML = html;
  $('#tokenTarget').textContent = '插入到：' + activeLabel();
  $('#undoRule').disabled = !editor.undo.length;
  $('#redoRule').disabled = !editor.redo.length;
  ['partLeft', 'partRight', 'partUp', 'partDown'].forEach((id) => { $('#' + id).disabled = !editor.selection; });
  $$('[data-gap-index]', el).forEach((button) => {
    const index = Number(button.dataset.gapIndex);
    button.addEventListener('click', () => setActive(index));
    button.addEventListener('dragover', (ev) => { ev.preventDefault(); button.classList.add('is-over'); });
    button.addEventListener('dragleave', () => button.classList.remove('is-over'));
    button.addEventListener('drop', (ev) => { ev.preventDefault(); button.classList.remove('is-over'); dropTokensAt(index); });
  });
  $$('[data-part-select]', el).forEach((chip) => {
    const index = Number(chip.dataset.partIndex);
    chip.addEventListener('click', () => {
      editor.selection = { index };
      editor.active = { kind: 'linear', insert: index + 1 };
      renderBuilder();
      renderTray();
    });
    chip.addEventListener('keydown', (ev) => {
      if (!ev.altKey) return;
      const directions = { ArrowLeft: 'left', ArrowRight: 'right', ArrowUp: 'up', ArrowDown: 'down' };
      if (directions[ev.key]) {
        ev.preventDefault();
        editor.selection = { index };
        moveSelectedPart(directions[ev.key]);
      }
    });
    chip.addEventListener('dragstart', (ev) => {
      editor.drag = { kind: 'part', index };
      builder.classList.add('is-dragging');
      ev.dataTransfer.setData('text/plain', 'part');
    });
    chip.addEventListener('dragend', () => { editor.drag = null; builder.classList.remove('is-dragging'); });
  });
  $$('[data-part-delete]', el).forEach((button) => button.addEventListener('click', (ev) => {
    ev.stopPropagation();
    const chip = button.closest('[data-part-index]');
    const index = Number(chip.dataset.partIndex);
    mutateRule(() => {
      const items = linearItems();
      items.splice(index, 1);
      applyLinearItems(items);
      editor.selection = null;
      editor.active = { kind: 'linear', insert: index };
    });
  }));
  $$('[data-text-start]', el).forEach((chip) => chip.addEventListener('dblclick', () => startTextEdit(Number(chip.dataset.partIndex))));
  const input = $('[data-text-input]', el);
  if (input) {
    input.focus();
    input.select();
    input.addEventListener('blur', () => commitTextEdit(input, false));
    input.addEventListener('keydown', (ev) => {
      if (ev.key === 'Enter') { ev.preventDefault(); commitTextEdit(input, false); }
      if (ev.key === 'Escape') { ev.preventDefault(); commitTextEdit(input, true); }
    });
  }
  renderValidation();
}
function startTextEdit(index) {
  editor.editingText = { index };
  renderBuilder();
}
function commitTextEdit(input, cancel) {
  const index = Number(input.dataset.partIndex);
  const value = input.value;
  editor.editingText = null;
  if (cancel) { renderBuilder(); return; }
  if (value.includes('/') || value.includes(PATH_SEP)) { toast('目录层级请使用独立的 / 元素', 'warn'); renderBuilder(); return; }
  if (value.includes('{') || value.includes('}')) { toast('花括号请通过令牌插入，普通文本暂不支持', 'warn'); renderBuilder(); return; }
  mutateRule(() => {
    const items = linearItems();
    if (value) items[index] = textPart(value);
    else items.splice(index, 1);
    applyLinearItems(items);
  });
}
function renderTray() {
  const el = $('#tokenTray');
  if (!el) return;
  const extras = [
    ['slash', '/ 目录级'], ['-', '-'], ['_', '_'], ['.', '.'], ['space', '空格'],
  ];
  let html = '<div class="token-group"><span class="tray-label">路径分隔</span><div class="tray-tokens">'
    + extras.map(([id, label]) => '<button class="tray-tok tray-tok--combo" type="button" draggable="true" data-extra="' + id + '">' + esc(label) + '</button>').join('')
    + '</div></div>';
  ATOM_GROUPS.forEach((group) => {
    html += '<div class="token-group"><span class="tray-label">' + esc(group.label) + '</span><div class="tray-tokens">'
      + group.atoms.map((token) => {
        const meta = ATOM_MAP[token];
        return '<button class="tray-tok" type="button" draggable="true" data-new-tokens="' + token + '" title="添加到' + activeLabel() + '">'
          + '<svg class="ico"><use href="#' + meta.ico + '"/></svg>' + esc(meta.label) + '</button>';
      }).join('') + '</div></div>';
  });
  html += '<div class="token-group"><span class="tray-label">快捷组合</span><div class="tray-tokens">'
    + COMBOS.map((combo) => '<button class="tray-tok tray-tok--combo" type="button" draggable="true" data-new-tokens="' + combo.tokens.join(',') + '">' + esc(combo.label) + '</button>').join('')
    + '</div></div>';
  el.innerHTML = html;
  const bind = (button, parts) => {
    button.addEventListener('click', () => insertLinearParts(parts()));
    button.addEventListener('dragstart', (ev) => {
      editor.drag = { kind: 'new', parts: parts() };
      ev.dataTransfer.setData('text/plain', 'parts');
    });
    button.addEventListener('dragend', () => { editor.drag = null; });
  };
  $$('[data-extra]', el).forEach((button) => bind(button, () => {
    const id = button.dataset.extra;
    return id === 'slash' ? [slashPart()] : [textPart(id === 'space' ? ' ' : id)];
  }));
  $$('[data-new-tokens]', el).forEach((button) => bind(button, () => button.dataset.newTokens.split(',').map(atomPart)));
}

function localRuleErrors() {
  const errors = [];
  const items = linearItems();
  if (items.some((part, index) => part.kind === 'slash'
    && (index === 0 || index === items.length - 1 || items[index - 1].kind === 'slash'))) {
    errors.push('/ 不能位于首尾或连续出现');
  }
  if (!editor.directories.length) errors.push('至少需要一个目录层');
  if (editor.directories.some((parts) => !parts.length)) errors.push('目录层不能为空');
  const dirParts = editor.directories.flat();
  if (dirParts.some((part) => part.kind === 'atom' && ATOM_MAP[part.token] && ATOM_MAP[part.token].fileOnly)) {
    errors.push('原名和扩展名只能放在最后一个 / 之后');
  }
  if (!dirParts.some((part) => part.kind === 'atom' && DATE_ATOMS.has(part.token))) {
    errors.push('目录中至少需要一个日期令牌');
  }
  const lastSlash = items.reduce((last, part, index) => part.kind === 'slash' ? index : last, -1);
  const fileParts = items.slice(lastSlash + 1);
  if (!fileParts.length) errors.push('路径末尾需要文件名');
  const fileAtoms = fileParts.filter((part) => part.kind === 'atom').map((part) => part.token);
  if (!fileAtoms.some((token) => IDENTITY_ATOMS.has(token))) errors.push('文件名需要原名或日期/时间令牌');
  const hasOriginal = fileAtoms.includes('{original}');
  const hasExt = fileAtoms.includes('{ext}');
  const lastPart = fileParts[fileParts.length - 1];
  const hasFixedExt = lastPart && lastPart.kind === 'text' && lastPart.text.startsWith('.') && lastPart.text.length > 1;
  if (!hasOriginal && !hasExt && !hasFixedExt) errors.push('文件名需要 . 和原扩展名，或直接使用原名');
  return errors;
}
function renderValidation() {
  const el = $('#ruleValidation');
  if (!el) return;
  const result = editor.previewResult;
  const errors = !editor.previewStale && result && !result.valid ? result.errors : localRuleErrors();
  const warnings = [];
  if (!editor.previewStale && result && result.valid) {
    if (result.collisions) warnings.push(result.collisions + ' 个样本目标重名');
    if (result.omitted_layers) warnings.push('目录省略/折叠 ' + result.omitted_layers + ' 层');
  }
  if (editor.previewError) warnings.push(editor.previewError);
  el.className = 'rule-validation' + (errors.length ? ' has-error' : warnings.length ? ' has-warning' : '');
  el.textContent = errors.length ? errors.join(' · ') : warnings.length ? warnings.join(' · ') : '规则可保存 · 预览与扫描使用同一个引擎渲染器';
  $('#rulesSave').disabled = errors.length > 0;
  $('#rulesSaveAs').disabled = errors.length > 0;
  const warn = $('#previewWarn');
  if (warn) {
    warn.hidden = !warnings.length;
    const span = $('span', warn);
    if (span) span.textContent = warnings.join(' · ');
  }
}
function buildPreviewTree(samples, dest) {
  const root = { id: 'root', parent: '', name: dest, path: dest, depth: 0, files: [], children: [], childMap: new Map(), count: 0 };
  samples.forEach((sample, sampleIndex) => {
    let node = root;
    sample.directories.forEach((dir) => {
      const id = (node.id === 'root' ? 'd:' : node.id + '/') + dir;
      let child = node.childMap.get(id);
      if (!child) {
        child = { id, parent: node.id, name: dir, path: node.path + PATH_SEP + dir, depth: node.depth + 1, files: [], children: [], childMap: new Map(), count: 0 };
        node.childMap.set(id, child);
        node.children.push(child);
      }
      node = child;
    });
    const sourceName = sample.source.split('/').pop().split(PATH_SEP).pop();
    node.files.push({
      id: 'f:' + node.id + '/' + sampleIndex, parent: node.id, name: sample.filename,
      meta: sample.omitted_layers ? '省略/折叠 ' + sample.omitted_layers + ' 层' : sourceName,
      path: sample.target,
    });
  });
  const finalize = (node) => {
    node.children.sort((a, b) => a.name.localeCompare(b.name, 'zh-Hans', { numeric: true }));
    node.children.forEach(finalize);
    node.count = node.files.length + node.children.reduce((sum, child) => sum + child.count, 0);
  };
  finalize(root);
  return root;
}

function renderPreview(focusId) {
  const el = $('#previewList');
  if (!el) return;
  const result = editor.previewResult;
  const samples = result && result.valid ? result.samples : [];
  const root = buildPreviewTree(samples, state.destination || ('H:' + PATH_SEP + '照片'));
  editor.previewDirs = [];
  const collectDirs = (node) => { editor.previewDirs.push(node.id); node.children.forEach(collectDirs); };
  collectDirs(root);
  let html = '';
  const walk = (node) => {
    const open = !editor.previewCollapsed.has(node.id);
    const icon = node.id === 'root' ? 'i-drive' : 'i-folder';
    html += '<button type="button" class="pv-tree-row' + (node.id === 'root' ? ' is-root' : '') + '" style="--d:' + node.depth + '"'
      + ' data-preview-node="' + esc(node.id) + '" data-pv-focus="' + esc(node.id) + '" data-parent="' + esc(node.parent) + '"'
      + ' role="treeitem" aria-level="' + (node.depth + 1) + '" aria-expanded="' + open + '" title="' + esc(node.path) + '">'
      + '<span class="pv-twisty"><svg class="ico" style="width:12px;height:12px"><use href="#i-chev-r"/></svg></span>'
      + '<svg class="pv-tree-ico"><use href="#' + icon + '"/></svg><span class="pv-tree-name">' + esc(node.name) + '</span>'
      + '<span class="pv-tree-count">' + node.count + '</span></button>';
    if (!open) return;
    node.children.forEach(walk);
    node.files.forEach((file) => {
      html += '<div class="pv-tree-file" style="--d:' + node.depth + '" data-pv-focus="' + esc(file.id) + '" data-parent="' + esc(file.parent) + '"'
        + ' role="treeitem" aria-level="' + (node.depth + 2) + '" tabindex="0" title="' + esc(file.path) + '">'
        + '<svg class="pv-tree-ico"><use href="#i-image"/></svg><span class="pv-file-name">' + esc(file.name) + '</span>'
        + '<span class="pv-file-meta">' + esc(file.meta) + '</span></div>';
    });
  };
  walk(root);
  el.innerHTML = html;
  el.onkeydown = handlePreviewKey;
  $$('[data-preview-node]', el).forEach((button) => button.addEventListener('click', () => {
    const id = button.dataset.previewNode;
    if (editor.previewCollapsed.has(id)) editor.previewCollapsed.delete(id);
    else editor.previewCollapsed.add(id);
    renderPreview(id);
  }));
  const toggle = $('#previewToggleAll');
  if (toggle) toggle.textContent = editor.previewDirs.every((id) => !editor.previewCollapsed.has(id)) ? '全部收起' : '全部展开';
  const badge = $('#previewBadge');
  if (badge) badge.textContent = result && result.valid ? samples.length + (result.placeholder ? ' 个占位样本' : ' 个真实样本') : '待校验';
  const foot = $('#previewFoot');
  if (foot) foot.textContent = !result ? '正在校验规则…' : result.placeholder
    ? '尚未扫描 · 当前使用占位样本，不读取文件内容'
    : '基于本次扫描 ' + result.total + ' 个文件中的 ' + samples.length + ' 个样本 · 保存后需重新扫描';
  const footNote = $('#ruleFootNote');
  if (footNote) footNote.innerHTML = '<svg class="ico"><use href="#i-refresh"/></svg>影响 ' + (state.plan ? state.plan.items.length : 0) + ' 个文件 · 保存后需重新计算计划';
  if (focusId) {
    const target = $$('[data-pv-focus]', el).find((item) => item.dataset.pvFocus === focusId);
    if (target) target.focus({ preventScroll: true });
  }
}

function handlePreviewKey(event) {
  const el = $('#previewList');
  const item = event.target.closest('[data-pv-focus]');
  if (!el || !item) return;
  const items = $$('[data-pv-focus]', el);
  const index = items.indexOf(item);
  const id = item.dataset.pvFocus;
  const nodeId = item.dataset.previewNode;
  const collapsed = nodeId && editor.previewCollapsed.has(nodeId);
  if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
    event.preventDefault();
    const next = items[index + (event.key === 'ArrowDown' ? 1 : -1)];
    if (next) next.focus();
  } else if (event.key === 'Home' || event.key === 'End') {
    event.preventDefault();
    items[event.key === 'Home' ? 0 : items.length - 1].focus();
  } else if (event.key === 'ArrowRight' && nodeId) {
    event.preventDefault();
    if (collapsed) { editor.previewCollapsed.delete(nodeId); renderPreview(id); }
    else {
      const child = items.find((candidate) => candidate.dataset.parent === nodeId);
      if (child) child.focus();
    }
  } else if (event.key === 'ArrowLeft') {
    if (nodeId && !collapsed) { event.preventDefault(); editor.previewCollapsed.add(nodeId); renderPreview(id); }
    else if (item.dataset.parent) {
      event.preventDefault();
      const parent = items.find((candidate) => candidate.dataset.pvFocus === item.dataset.parent);
      if (parent) parent.focus();
    }
  }
}
async function refreshPreview() {
  const seq = ++editor.previewSeq;
  syncEditorRule();
  try {
    const result = await API.layoutPreview({ directories: editor.tokens, filename: editor.template });
    if (seq !== editor.previewSeq) return;
    editor.previewResult = result;
    editor.previewStale = false;
    editor.previewError = '';
  } catch (error) {
    if (seq !== editor.previewSeq) return;
    editor.previewError = '预览服务暂时不可用：' + error.message;
  }
  renderPreview();
  renderValidation();
}
function schedulePreview() {
  clearTimeout(editor.previewTimer);
  editor.previewStale = true;
  renderValidation();
  editor.previewTimer = setTimeout(refreshPreview, 90);
}

function renderEditor() {
  syncEditorRule();
  renderBuilder();
  renderTray();
  renderPreview();
  schedulePreview();
  const sel = $('#presetSelect');
  if (sel) sel.value = editor.presetId || 'custom';
  const desc = $('#presetDesc');
  if (desc) {
    const p = PRESETS.find((x) => x.id === (editor.presetId || 'custom'));
    desc.textContent = p ? p.desc : '自定义原子组合规则。';
  }
}
function markCustom() {
  editor.presetId = 'custom';
  const sel = $('#presetSelect');
  if (sel) sel.value = 'custom';
  const desc = $('#presetDesc');
  if (desc) desc.textContent = '自由组合原子令牌与文本片段。';
}
function openRules() {
  resetEditor(state.ruleTokens, state.ruleTemplate, state.configId || 'custom');
  $('#rulesOverlay').hidden = false;
  renderEditor();
}
function closeRules() {
  clearTimeout(editor.previewTimer);
  editor.previewSeq += 1;
  $('#rulesOverlay').hidden = true;
}
function applyPresetToState(preset) {
  resetEditor(preset.tokens, preset.tpl, preset.id);
  renderEditor();
}
function updateRuleUI() {
  const sel = $('#configSelect');
  sel.value = state.configId || 'custom';
  sel.title = PRESETS.find((p) => p.id === sel.value)?.desc || '';
  // 目标根已在上方完整显示。层级预览只展示相对结构，避免长挂载路径把文件名挤掉。
  const pat = $('#rulePattern');
  const levels = [...state.ruleTokens, state.ruleTemplate];
  pat.title = levels.join(PATH_SEP);
  pat.innerHTML = '<span><svg class="ico"><use href="#i-folder"/></svg>目标文件夹</span>';
  levels.forEach((level, index) => {
    const crumb = document.createElement('span');
    const name = parseParts(level).map((part) => {
      if (part.kind === 'text') return part.text;
      return part.token === '{original}' ? '原文件名' : ATOM_MAP[part.token].label;
    }).join('');
    crumb.innerHTML = '<svg class="ico"><use href="#i-chev-r"/></svg>';
    if (index === levels.length - 1) crumb.innerHTML += '<svg class="ico"><use href="#i-image"/></svg>';
    crumb.append(name);
    pat.append(crumb);
  });
}

// ---------- 对话框 / Toast / 主题 ----------

function toast(msg, kind) {
  const wrap = $('#toastWrap');
  if (!wrap) return;
  const k = kind || 'success';
  const cls = k === 'warn' ? ' is-warn' : k === 'danger' ? ' is-danger' : k === 'info' ? ' is-info' : '';
  const ico = k === 'warn' ? 'i-warning' : k === 'danger' ? 'i-x' : k === 'info' ? 'i-info' : 'i-check';
  // 连续重扫可能返回相同结果，不让旧的同文案提示遮住冲突选项。
  for (const item of [...wrap.children]) {
    if (item.textContent === msg) item.remove();
  }
  const div = document.createElement('div');
  div.className = 'toast' + cls;
  div.innerHTML = '<svg class="ico"><use href="#' + ico + '"/></svg><span></span>';
  div.querySelector('span').textContent = msg;
  wrap.appendChild(div);
  while (wrap.children.length > 3) wrap.removeChild(wrap.firstElementChild);
  setTimeout(() => {
    div.style.opacity = '0';
    div.style.transition = 'opacity .16s';
    setTimeout(() => div.remove(), 180);
  }, 3200);
}

let dialogOnOk = null;
function openDialog({ title, body, extra, ok = '确认', onOk }) {
  const layer = $('#dialogLayer');
  if (!layer) return;
  const t = $('#dlTitle');
  if (t) t.textContent = title;
  const b = $('#dlBody');
  if (b) b.innerHTML = body + (extra ? '<p class="dialog-extra">' + esc(extra) + '</p>' : '');
  const o = $('#dlOk');
  if (o) o.textContent = ok;
  dialogOnOk = onOk;
  layer.hidden = false;
}
function closeDialog() {
  const layer = $('#dialogLayer');
  if (layer) layer.hidden = true;
  dialogOnOk = null;
}

const THEME_KEY = 'photosmith-theme';
function applyTheme(mode) {
  document.documentElement.setAttribute('data-theme', mode);
  const ico = $('#themeIcon');
  if (ico) ico.querySelector('use').setAttribute('href', mode === 'dark' ? '#i-sun' : '#i-moon');
  const toggle = $('#themeToggle');
  const hint = mode === 'dark' ? '切换到浅色模式' : '切换到深色模式';
  toggle.setAttribute('aria-label', hint);
  toggle.title = hint;
}
function toggleTheme() {
  const next = document.documentElement.getAttribute('data-theme') === 'dark' ? 'light' : 'dark';
  applyTheme(next);
  try { localStorage.setItem(THEME_KEY, next); } catch (e) {}
}

// ---------- 视图切换 ----------

// 视图 = 工作区（整理 / 去重 / 隔离区）。整理内部的路径 / 计划 / 执行 / 完成是阶段，
// 由阶段条切换，不再各占一个导航项 —— 没有计划时点「整理计划」只会弹提示，那不是一个视图。
function setView(view, stage) {
  state.view = view;
  $$('.view[data-panel]').forEach((v) => { v.hidden = v.dataset.panel !== view; });
  $$('.nav-item[data-view]').forEach((n) => {
    const active = n.dataset.view === view;
    n.classList.toggle('is-active', active);
    if (active) n.setAttribute('aria-current', 'page');
    else n.removeAttribute('aria-current');
  });
  const ws = $('#workspace');
  if (ws) ws.scrollTop = 0;
  if (view === 'organize') {
    setStage(stage || state.stage);
    updatePrimary();
  }
  if (view === 'dedupe' && !state.dedupeDone) renderDedupe();
  if (view === 'quarantine') loadTrash();
}

// 阶段条：只允许进入已解锁的阶段，其余显示为禁用并给出原因。
const STAGES = [
  { id: 'path', no: '1', label: '选择路径' },
  { id: 'plan', no: '2', label: '预览计划' },
  { id: 'exec', no: '3', label: '执行整理' },
  { id: 'complete', no: '4', label: '完成' },
];

function stageAvailable(id) {
  if (id === 'path' || id === 'plan') return true;
  if (id === 'exec') return state.running || state.runState !== 'idle';
  return state.runState === 'done';
}

function setStage(stage) {
  if (!stageAvailable(stage)) stage = currentStage();
  state.stage = stage;
  const empty = $('#planEmpty');
  if (empty) {
    // 点「计划」但还没扫过：给一个能直接走的入口，别只留一张空表格。
    const deserted = stage === 'plan' && !state.planLoaded;
    empty.hidden = !deserted;
    $('#planTargetBadge').hidden = deserted;
    $('#planEyebrow').hidden = deserted;
    const grid = $('#planGrid');
    if (grid) grid.hidden = deserted;
    const actions = $('#planActionbar');
    if (actions) actions.hidden = deserted;
    const cost = $('#costBar');
    if (cost) cost.hidden = deserted;
  }
  // 「完成」复用执行面板：那里本来就显示最终结果与失败项，
  // 单独再做一个空面板只会让任务完成后整个工作区变白。
  const panel = stage === 'complete' ? 'exec' : stage;
  $$('[data-stage]').forEach((el) => { el.hidden = el.dataset.stage !== panel; });
  renderStagebar();
}

function currentStage() {
  if (state.runState === 'done') return 'complete';
  if (state.running || state.runState === 'stopped' || state.runState === 'failed') return 'exec';
  if (state.planLoaded) return 'plan';
  return 'path';
}

function renderStagebar() {
  const host = $('#stageBar');
  if (!host) return;
  const now = currentStage();
  host.innerHTML = STAGES.map((s) => {
    const open = stageAvailable(s.id);
    const cls = ['stage-step'];
    if (s.id === state.stage) cls.push('is-current');
    const done = STAGES.findIndex((x) => x.id === now) > STAGES.findIndex((x) => x.id === s.id);
    if (done) cls.push('is-done');
    const why = open ? '' : (s.id === 'exec' ? '计划确认并开始执行后可用' : '任务完成后可用');
    return '<button class="' + cls.join(' ') + '" type="button" data-stage-go="' + s.id + '"'
      + (open ? '' : ' disabled')
      + (why ? ' title="' + esc(why) + '"' : '')
      + (s.id === state.stage ? ' aria-current="step"' : '') + '>'
      + '<span class="stage-index">' + s.no + '</span>'
      + '<span class="stage-label">' + s.label + '</span>'
      + (done ? '<span class="stage-check"><svg class="ico"><use href="#i-check"/></svg></span>' : '')
      + '</button>';
  }).join('<span class="stage-link" aria-hidden="true"></span>');
}

function updatePrimary() {
  const btn = $('#primaryAction');
  if (!btn) return;
  const txt = btn.querySelector('span');
  const use = btn.querySelector('use');
  if (!txt || !use) return;
  if (state.running) { txt.textContent = '查看执行'; use.setAttribute('href', '#i-activity'); }
  else if (state.planLoaded) { txt.textContent = '查看计划'; use.setAttribute('href', '#i-list-tree'); }
  else if (state.scanning) { txt.textContent = '正在扫描…'; use.setAttribute('href', '#i-refresh'); }
  else { txt.textContent = '扫描并预览'; use.setAttribute('href', '#i-scan'); }
  const rescan = $('#rescanBtn');
  if (rescan) {
    rescan.hidden = !state.scanned && !state.planLoaded;
    rescan.disabled = state.scanning || state.running;
  }
}

// ---------- 数据加载 ----------

function driveLabel(d) {
  const types = { cloud_mount: '云盘', removable: '相机卡', network_share: '网络盘', local: '本地盘' };
  const letter = d.path?.match(/^[a-z]:/i);
  return (types[d.kind] || '未知设备') + (letter ? ' ' + letter[0] : '');
}
function sourceLabel() {
  return state.srcDriver ? driveLabel(state.srcDriver) : '未知来源';
}
function destLabel() {
  return state.dstDriver ? driveLabel(state.dstDriver) : '未知目标';
}
function badgeClass(kind) {
  if (kind === 'cloud_mount') return 'badge--cloud';
  if (kind === 'removable') return 'badge--camera';
  return 'badge--local';
}
function badgeIcon(kind) {
  if (kind === 'cloud_mount') return 'i-cloud';
  if (kind === 'removable') return 'i-card';
  return 'i-drive';
}

// 后端在新扫描开始时立即作废旧计划；失败时也不能保留可点击的旧执行按钮。
function clearPlan() {
  state.plan = null;
  state.planLoaded = false;
  state.scanned = false;
  state.scanMeta = null;
  state.runState = 'idle';
  planRoot = null;
  nodeMap.clear();
  closeExecuteConfirm();
  for (const id of ['summaryCard', 'scanDetailBtn', 'indexHint']) {
    const el = $('#' + id);
    if (el) el.hidden = true;
  }
  setStage(state.stage);
  updatePrimary();
  updateTaskbar();
}

async function saveConfig(cfg) {
  await API.saveConfig(cfg);
  clearPlan();
  resetDedupe();
}

async function removeSource(index) {
  try {
    const cfg = await API.config();
    if (cfg.source.length < 2 || cfg.source[index] !== state.source[index]) return;
    cfg.source.splice(index, 1);
    await saveConfig(cfg);
    await loadState();
    toast('已从扫描列表移除，文件未改动', 'success');
  } catch (e) {
    toast('保存源路径失败: ' + e.message, 'danger');
  }
}

function renderMode(mode) {
  $$('#modeSeg button').forEach((b) => {
    const selected = b.dataset.mode === mode;
    b.classList.toggle('is-on', selected);
    b.setAttribute('aria-pressed', String(selected));
  });
}

async function loadState() {
  const s = await API.state();
  state.source = s.source || [];
  state.destination = s.destination || '';
  state.routes = Array.isArray(s.routes) ? s.routes.slice() : [];
  state.mode = s.mode;
  renderMode(state.mode);
  state.configPath = s.config_path;
  state.srcDriver = s.source_driver;
  state.dstDriver = s.dest_driver;
  state.busy = s.busy;

  // 引擎直接返回每层模板；旧复合令牌由编辑器解析成原子。
  if (Array.isArray(s.layout)) state.ruleTokens = s.layout.slice();
  state.ruleTemplate = s.filename_template || '{original}';
  // 兼容旧配置中的 {MMdd} 等复合令牌，只用于匹配预设，保留用户原模板。
  const normalize = (template) => parseParts(template).map((p) => p.token ?? p.text).join('');
  const dirs = state.ruleTokens.map(normalize);
  const preset = PRESETS.find((p) => p.tokens.length === dirs.length
    && p.tokens.every((token, i) => normalize(token) === dirs[i])
    && normalize(p.tpl) === normalize(state.ruleTemplate));
  state.configId = preset ? preset.id : 'custom';
  state.configName = preset ? preset.name : '自定义规则';

  // 顶部开关同步真实配置
  API.config().then((cfg) => {
    const sub = $('#optSubdirs');
    if (sub) sub.checked = cfg.recursive !== false;
    const vf = $('#optVerify');
    if (vf) vf.checked = (cfg.verify && cfg.verify.mode) ? cfg.verify.mode !== 'none' : true;
    const pair = $('#optPair');
    if (pair) pair.checked = cfg.pair_raw_jpeg !== false;

  }).catch(() => {});

  renderOrganize(s);
  updateRuleUI();
}

function renderOrganize(s) {
  const src = $('#srcPath');
  if (src) src.value = (s.source && s.source[0]) || '';
  const dst = $('#dstPath');
  if (dst) dst.value = s.destination || '';

  const sb = $('#srcBadge');
  sb.hidden = !s.source_driver;
  if (s.source_driver) {
    sb.className = 'badge ' + badgeClass(s.source_driver.kind);
    sb.innerHTML = '<svg class="ico"><use href="#' + badgeIcon(s.source_driver.kind) + '"/></svg>' + esc(sourceLabel());
  }
  const db = $('#dstBadge');
  db.hidden = !s.dest_driver;
  if (s.dest_driver) {
    db.className = 'badge ' + badgeClass(s.dest_driver.kind);
    db.innerHTML = '<svg class="ico"><use href="#' + badgeIcon(s.dest_driver.kind) + '"/></svg>' + esc(destLabel());
  }

  const sm = $('#srcMeta');
  if (sm) {
    sm.hidden = state.source.length < 2;
    sm.textContent = state.source.length + ' 个源';
  }
  $('#srcRemove').hidden = state.source.length < 2;
  const extras = $('#extraSources');
  extras.innerHTML = state.source.slice(1).map((path, i) =>
    '<div class="path-row"><div class="path-label"><span class="lbl">源文件夹 ' + (i + 2) + '</span></div>'
    + '<div class="path-field"><svg class="ico"><use href="#i-folder"/></svg>'
    + '<input class="path-input" readonly aria-label="源文件夹 ' + (i + 2) + '" value="' + esc(path) + '">'
    + '<button class="path-browse" data-source-edit="' + (i + 1) + '">浏览</button>'
    + '<button class="path-browse" data-source-remove="' + (i + 1) + '">移除</button></div></div>'
  ).join('');
  $$('[data-source-edit]', extras).forEach((b) => { b.onclick = () => openPicker('source', +b.dataset.sourceEdit); });
  $$('[data-source-remove]', extras).forEach((b) => { b.onclick = () => removeSource(+b.dataset.sourceRemove); });
  const sub = $('#brandSub');
  sub.textContent = s.destination || '未设置目标文件夹';
  sub.title = sub.textContent;
  $('#appVersion').textContent = 'PhotoSmith v' + s.version;
  $('#aboutVersion').textContent = 'v' + s.version;
  updateStorageStatus(s);
}

function updateStorageStatus(s) {
  state.indexed = s.indexed_files;
  $('#connPill').classList.toggle('is-off', !s.destination_exists);
  $('#connText').textContent = s.destination_exists ? '目标目录可用' : '未找到目标目录';

  // 索引卡
  const idxNum = $('#indexNum');
  if (idxNum) idxNum.textContent = (s.indexed_files || 0).toLocaleString();
  const idxDrive = $('#indexDrive');
  if (idxDrive) idxDrive.textContent = destLabel();
  const idxIcon = $('#indexDriveIcon');
  if (idxIcon) {
    const kind = s.dest_driver ? s.dest_driver.kind : 'unknown';
    idxIcon.innerHTML = '<use href="#' + badgeIcon(kind) + '"/>';
    idxIcon.style.color = kind === 'cloud_mount' ? 'var(--accent)' : 'var(--muted)';
  }

  // 索引命中率只在有扫描结果时出现，不猜
  if (!state.scanMeta) {
    const ih = $('#indexHint');
    if (ih) ih.hidden = true;
  }

  const dedupeBadge = $('#dedupeIndexBadge');
  if (dedupeBadge) dedupeBadge.textContent = '索引 ' + (s.indexed_files || 0).toLocaleString() + ' 个文件';
}

async function loadPlan() {
  try {
    const plan = await API.plan();
    setPlan(plan);
    // 刷新页面时没有 scan.finished 事件，摘要卡要靠计划本身补上；
    // 缓存命中率那类只存在于扫描事件的字段留空，不编造。
    if (state.scanMeta) renderScanSummary(state.scanMeta, null);
    else renderSummaryFromPlan(plan);
    return true;
  } catch (e) {
    return false;
  }
}

// 只有计划摘要时能填的部分：文件数、总大小、冲突与警告数、设备分布。
function renderSummaryFromPlan(plan) {
  const card = $('#summaryCard');
  if (!card || !plan || !plan.summary) return;
  const s = plan.summary;
  const set = (sel, v) => { const el = $(sel); if (el) el.textContent = v; };
  set('#metric-files', (s.items || 0).toLocaleString());
  set('#metric-size', fmtBytes(s.bytes || 0));
  set('#metric-devices-val', deviceGroups().length);
  set('#metric-warnings-val', (s.conflicts || 0) + (s.warnings || 0));
  const warnSub = $('#metric-warnings-sub');
  if (warnSub) {
    const parts = [];
    if (s.conflicts) parts.push(s.conflicts + ' 个重名冲突');
    if (s.warnings) parts.push(s.warnings + ' 项警告');
    warnSub.textContent = parts.length ? parts.join(' · ') : '无冲突';
  }
  const meta = $('#scanMeta');
  if (meta) meta.textContent = '计划来自上一次扫描 · 重新扫描可更新元数据';

  // 计划里没有时间跨度与吞吐信息，这两格直接隐藏，不填占位符。
  const spanMetric = $('#metric-span-val');
  if (spanMetric) {
    const box = spanMetric.closest('.metric');
    if (box) box.hidden = true;
  }
  const sizeSub = $('#metric-size-sub');
  if (sizeSub) sizeSub.hidden = true;
  const devSub = $('#metric-devices-sub');
  if (devSub) devSub.hidden = true;
  const costStrip = $('#scanCloud') && $('#scanCloud').closest('.cost-strip');
  if (costStrip) costStrip.hidden = true;

  const chips = $('#deviceChips');
  if (chips && planRoot) {
    chips.innerHTML = deviceGroups().map((g) => deviceChip(g.name, g.count)).join('');
  }
}

async function loadTrash() {
  try {
    const t = await API.trash();
    state.trash = t.entries || [];
    state.trashRetain = t.retain_days;
    state.trashRoot = t.root || '';
    renderQuarantine();
  } catch (e) {
    toast('读取隔离区失败: ' + e.message, 'danger');
  }
}

// ---------- 动作：扫描 ----------

async function startScan() {
  if (state.scanning || state.running) return;
  state.scanning = true;
  clearPlan();
  let summary = null;
  const btn = $('#primaryAction');
  if (btn) btn.disabled = true;
  updatePrimary();

  const t0 = Date.now();
  try {
    await API.scan((ev) => {
      if (ev.type === 'scan.progress') {
        const label = btn && btn.querySelector('span');
        if (label) label.textContent = '已发现 ' + ev.files_found + ' 个文件';
      } else if (ev.type === 'scan.finished') {
        summary = ev;
        state.scanMeta = ev;
        state.scanned = true;
      } else if (ev.type === 'error') {
        toast('扫描失败: ' + ev.message, 'danger');
      }
    });
  } catch (e) {
    toast('扫描失败: ' + e.message, 'danger');
  } finally {
    state.scanning = false;
    if (btn) btn.disabled = false;
    updatePrimary();
  }

  // 只有收到本轮完成事件才加载对应计划。
  if (summary) {
    const m = summary;
    renderScanSummary(m, Date.now() - t0);
    await loadPlan();
    // 首次扫描可能创建目标目录和索引。后台刷新状态，避免慢挂载盘拖住计划预览。
    API.state().then((s) => {
      if (state.scanMeta === m && s.destination === state.destination) updateStorageStatus(s);
    }).catch(() => {});
    updatePrimary();
    if (m.items > 0) {
      toast('扫描完成 · 共 ' + m.items + ' 个文件', 'success');
      setView('organize', 'plan');
    } else {
      toast('扫描完成，但没有找到可整理的文件', 'warn');
    }
  }
}

function renderScanSummary(m, wallMs) {
  const card = $('#summaryCard');
  // 默认折叠：结论在头部一行说完，统计细节等用户点「扫描详情」再展开。

  const set = (sel, v) => { const el = $(sel); if (el) el.textContent = v; };
  set('#metric-files', m.items.toLocaleString());
  set('#metric-size', fmtBytes(m.bytes));
  set('#metric-devices-val', deviceGroups().length);
  set('#metric-warnings-val', (m.conflicts || 0) + (m.warnings || 0));
  const warnSub = $('#metric-warnings-sub');
  if (warnSub) {
    const parts = [];
    if (m.conflicts) parts.push(m.conflicts + ' 个重名冲突');
    if (m.warnings) parts.push(m.warnings + ' 项警告');
    warnSub.textContent = parts.length ? parts.join(' · ') : '无冲突';
  }

  // RAW+JPEG 配对统计
  const rawEl = $('#metric-raw');
  if (rawEl && state.plan) {
    const raws = state.plan.items.filter((i) => /\.(rw2|arw|cr2|cr3|nef|dng|raf|orf|pef|srw|3fr)$/i.test(i.target)).length;
    rawEl.textContent = raws ? raws + ' 个 RAW' : '无 RAW';
  }

  const span = $('#metric-span-val');
  const spanSub = $('#metric-span-sub');
  if (span && state.plan && state.plan.items.length) {
    const dates = state.plan.items
      .map((i) => /(\d{4})-(\d{2})-(\d{2})/.exec(i.reason))
      .filter(Boolean)
      .map((x) => x[0])
      .sort();
    if (dates.length) {
      const a = dates[0], b = dates[dates.length - 1];
      span.innerHTML = a === b ? a : a + '<br>→ ' + b;
      if (spanSub) spanSub.textContent = a === b ? '单一日期' : '跨 ' + dates.length + ' 个日期';
    }
  }

  const indexHint = $('#indexHint');
  const reads = (m.from_cache || 0) + (m.exif_reads || 0);
  const hitPct = reads ? Math.round((m.from_cache || 0) / reads * 100) : 0;
  if (indexHint && reads) {
    indexHint.hidden = false;
    indexHint.textContent = '本次扫描索引命中 ' + hitPct + '%';
  }

  const meta = $('#scanMeta');
  if (meta) {
    meta.innerHTML = '扫描完成 · ' + fmtSec(Math.round(m.duration_ms / 1000))
      + ' · 元数据缓存命中 ' + hitPct + '%'
      + (m.skipped ? ' · 过滤 ' + m.skipped + ' 个' : '');
  }

  const badge = $('#scan-badge');
  if (badge) badge.textContent = '✓ 可生成计划';

  const configured = configuredRoots().length;
  const rootLabel = configured > 1 ? configured + ' 个目标根' : esc(destLabel());
  const cloud = $('#scanCloud');
  if (cloud) cloud.innerHTML = '计划将写入 ' + rootLabel + ' · ' + m.items + ' 个文件 · ' + fmtBytes(m.bytes);

  const eta = $('#scanEta');
  if (eta) {
    const rate = rateFor(state.dstDriver ? state.dstDriver.kind : 'unknown');
    const secs = rate > 0 ? Math.round(m.items / rate) : null;
    if (secs != null) {
      const mbPerSec = secs > 0 ? m.bytes / secs / 1048576 : 0;
      eta.innerHTML = '预计 <b>' + fmtSec(secs) + '</b> · ' + mbPerSec.toFixed(1) + ' MB/s';
    }
  }

  // 设备 chip
  const chips = $('#deviceChips');
  if (chips && planRoot) {
    chips.innerHTML = deviceGroups().map((g) => deviceChip(g.name, g.count)).join('');
  }
  const devSub = $('#metric-devices-sub');
  if (devSub && planRoot) {
    devSub.textContent = deviceGroups().map((g) => g.name).join(' · ');
  }
  const sizeSub = $('#metric-size-sub');
  if (sizeSub) sizeSub.textContent = rootLabel + ' 将写入 ' + fmtBytes(m.bytes);


  // 执行页范围
  const scope = $('#execScope');
  if (scope) scope.textContent = m.items + ' 个文件 · ' + fmtBytes(m.bytes);
  const progCount = $('#progCount');
  if (progCount) progCount.textContent = '0 / ' + m.items + ' 个文件';
  const sub2 = $('#statProcessedSub');
  if (sub2) sub2.textContent = '0 B / ' + fmtBytes(m.bytes);
  const allCount = $('[data-exec-tab="all"] .count');
  if (allCount) allCount.textContent = m.items;

  // 有扫描结果才出现「扫描详情」开关
  const detailBtn = $('#scanDetailBtn');
  if (detailBtn) detailBtn.hidden = false;
}

// ---------- 动作：执行 ----------

async function startApply() {
  if (state.running) { setView('organize', 'exec'); return; }
  if (!state.planLoaded) { toast('还没有计划', 'warn'); return; }

  // 每项决策都写回计划；不能把某一项的覆盖选择扩散到整批任务。
  const decisions = activeConflicts().map((f) => {
    const decision = decisionOf(f);
    return {
      id: f.id,
      skip: decision === 'skip',
      on_same_name: decision === 'skip' ? null : (decision === 'overwrite' ? 'overwrite' : 'auto_rename'),
    };
  });
  if (decisions.length) {
    try {
      await API.planDecisions(decisions);
    } catch (e) {
      toast('冲突决策保存失败: ' + e.message, 'danger');
      return;
    }
  }

  state.running = true;
  state.runState = 'running';
  state.processed = 0;
  state.total = state.plan.summary.items;
  state.bytesDone = 0;
  state.bytesTotal = executionTotals().bytes;
  state.failed = 0;
  state.execRows = [];
  state.failedRows = [];
  state.eta = null;
  closeExecuteConfirm();
  setView('organize', 'exec');
  updateExecUi();
  updateTaskbar();
  updatePrimary();

  // 挂载盘可能一次回传数百条进度，限制每帧只更新一次列表。
  let frame = 0;
  const scheduleRender = () => {
    if (frame) return;
    frame = requestAnimationFrame(() => {
      frame = 0;
      renderExec();
      updateTaskbar();
    });
  };
  const t0 = Date.now();
  try {
    await API.apply(
      { dry_run: false },
      (ev) => {
      if (ev.type === 'apply.started') {
        state.concurrency = ev.concurrency || state.concurrency;
        updateExecUi();
      } else if (ev.type === 'apply.progress') {
        state.processed = ev.done;
        state.total = ev.total;
        state.bytesDone = ev.bytes_done;
        state.eta = ev.eta_sec;
        const elapsed = (Date.now() - t0) / 1000;
        state.speed = elapsed > 0 ? ev.bytes_done / elapsed / 1048576 : 0;
        scheduleRender();
      } else if (ev.type === 'apply.item') {
        const row = {
          name: ev.target.split('\\').pop(),
          status: ev.status,
          bytes: ev.bytes,
          durationMs: ev.duration_ms,
          errorCode: ev.error_code,
          target: ev.target,
        };
        state.execRows.unshift(row);
        if (state.execRows.length > 200) state.execRows.pop();
        if (ev.status === 'failed' || ev.status === 'verified_failed') {
          state.failed++;
          state.failedRows.unshift(row);
          if (state.failedRows.length > 200) state.failedRows.pop();
        }
        scheduleRender();
      } else if (ev.type === 'apply.finished') {
        state.processed = ev.ok + ev.skipped + (ev.resumed || 0);
        state.failed = ev.failed;
        state.bytesDone = ev.bytes;
        state.speed = 0;
        state.eta = 0;
        const stopped = ev.exit_code === 3;
        const incomplete = ev.exit_code !== 0 && !stopped;
        state.runState = stopped ? 'stopped' : (incomplete ? 'failed' : 'done');
        const title = stopped ? '已停止' : (incomplete ? '执行未完全成功' : '执行完成');
        toast(title + ' · 本次成功 ' + ev.ok + ' · 已续跑 ' + (ev.resumed || 0) + ' · 失败 ' + ev.failed + ' · ' + fmtSec(Math.round(ev.duration_ms / 1000)),
          ev.exit_code === 0 ? 'success' : 'warn');
      } else if (ev.type === 'log' && ev.level === 'warn') {
        toast(ev.message, 'warn');
      } else if (ev.type === 'error') {
        toast('执行失败: ' + ev.message, 'danger');
      }
    });
  } catch (e) {
    toast('执行失败: ' + e.message, 'danger');
  } finally {
    if (frame) cancelAnimationFrame(frame);
    state.running = false;
    // 完成态只表示 exit_code=0；断流、部分失败与停止都保留可续跑状态。
    if (state.runState !== 'stopped' && state.runState !== 'done') {
      state.runState = 'failed';
    }
    // 跑完（或停干净）后阶段条要跟着走，停在「执行」会让条上的「完成」永远点不到。
    if (state.view === 'organize') setStage(currentStage());
    await loadPlan();
    renderExec();
    updateTaskbar();
    updatePrimary();
    await loadTrash();
  }
}

async function stopApply() {
  try {
    await API.stopApply();
    state.runState = 'stopped';
    updateExecUi();
    updateTaskbar();
    toast('已请求停止 · 正在写入的文件会先完成', 'warn');
  } catch (e) {
    toast('停止失败: ' + e.message, 'danger');
  }
}

// ---------- 动作：去重 ----------

function resetDedupe() {
  state.groupPage = 0;
  state.dedupeDone = false;
  state.dedupeTiers = {};
  state.dedupeGroups = [];
  state.reviewChecks.clear();
  state.dedupeCompare = [];
  state.dupMoved.clear();
  state.similarStats = null;
  renderDedupe();
}

async function runDedupe() {
  if (state.dedupeRunning || state.dedupeMoving) return;
  state.dedupeRunning = true;
  resetDedupe();
  // 服务端在分析结束后连续推送分组，逐组重画会重复创建所有缩略图。
  const groups = [];

  try {
    await API.dedupe({ tier: 3, similarity: state.similarity, threshold: state.similarityThreshold }, (ev) => {
      if (ev.type === 'dedupe.tier') {
        state.dedupeTiers[ev.tier] = { groups: ev.groups, bytes: ev.bytes_to_read };
      } else if (ev.type === 'dedupe.group') {
        groups.push(ev);
      } else if (ev.type === 'dedupe.finished') {
        state.dedupeGroups = groups;
        state.dedupeTiers.stats = ev.stats;
        state.similarStats = {
          groups: ev.stats.similar_groups || 0,
          files: ev.stats.similar_files || 0,
          bytes: ev.stats.similar_reclaimable_bytes || 0,
        };
        state.dedupeDone = true;
        const s = ev.stats;
        toast('去重完成 · 完全重复 ' + s.tier3_groups + ' 组 · 确认可回收 ' + fmtBytes(s.reclaimable_bytes)
          + (s.similar_groups ? ' · 相似图 ' + s.similar_groups + ' 组待复核' : ''), s.groups || s.read_failures ? 'warn' : 'success');
      } else if (ev.type === 'error') {
        toast('去重失败: ' + ev.message, 'danger');
      }
    });
  } catch (e) {
    toast('去重失败: ' + e.message, 'danger');
  } finally {
    state.dedupeRunning = false;
    renderDedupe();
  }
}

function moveSelectedDuplicates() {
  if (state.dedupeMoving) return;
  const picked = state.dedupeGroups.flatMap((g) => g.files.map((f) => ({ ...f, tier: g.tier })))
    .filter((f) => state.reviewChecks.has(f.path) && !f.keep && !state.dupMoved.has(f.path));
  if (!picked.length) return;
  const similar = picked.filter((f) => f.tier === 4).length;
  const bytes = picked.reduce((s, f) => s + f.bytes, 0);
  openDialog({
    title: '移入隔离区 ' + picked.length + ' 个文件？',
    body: '<p>将从原位置移走 ' + picked.length + ' 个文件（' + fmtBytes(bytes) + '），保留项不动。</p>'
      + '<p>文件会进入隔离区，可从「隔离区」工作区恢复。</p>'
      + (similar ? '<p class="dialog-warning"><b>其中 ' + similar + ' 个仅判定为相似图，并非完全重复。</b>请确认已逐张看过对比。</p>' : ''),
    ok: '确认移入',
    onOk: async () => {
      state.dedupeMoving = true;
      updateReviewbar();
      try {
        const r = await API.dedupeTrash(picked.map((f) => f.path), similar > 0);
        const moved = new Set((r.entries || []).map((e) => e.original));
        moved.forEach((p) => {
          state.dupMoved.add(p);
          state.reviewChecks.delete(p);
        });
        state.dedupeCompare = state.dedupeCompare.filter((p) => !moved.has(p));
        state.dedupeGroups = state.dedupeGroups.map((g) => {
          const files = g.files.filter((f) => !moved.has(f.path));
          return { ...g, files, reclaimable: files.filter((f) => !f.keep).reduce((s, f) => s + f.bytes, 0) };
        }).filter((g) => g.files.length > 1);
        if (r.stats) {
          state.dedupeTiers.stats = r.stats;
          state.similarStats = {
            groups: r.stats.similar_groups || 0,
            files: r.stats.similar_files || 0,
            bytes: r.stats.similar_reclaimable_bytes || 0,
          };
        }
        await loadTrash();
        toast('已移入 ' + r.moved + ' 个文件 · ' + fmtBytes(r.bytes)
          + (r.failed ? ' · ' + r.failed + ' 个失败' : ''), r.failed ? 'warn' : 'success');
        if (r.failed && r.errors && r.errors.length) {
          toast('首个失败: ' + r.errors[0].error, 'danger');
        }
      } catch (e) {
        toast('移入隔离区失败: ' + e.message, 'danger');
      } finally {
        state.dedupeMoving = false;
        renderDedupe();
      }
    },
  });
}

// ---------- 计划动作 ----------

// 「重新扫描」不是「把内存里的计划再读一遍」：改过规则或源目录之后，
// 只有重新走一次扫盘才能得到新计划。按钮文字与行为在这里对齐。
async function recalcPlan() {
  await startScan();
}

function placeLabel(p) {
  if (!p) return '';
  return [p.country, p.province, p.city, p.district].filter(Boolean).join('/');
}

function gpsLabel(g) {
  if (!g || typeof g.lat !== 'number') return '';
  return g.lat.toFixed(4) + ',' + g.lon.toFixed(4);
}

function exportCSV() {
  if (!state.plan) return;
  const head = ['id', 'source', 'target', 'bytes', 'action', 'reason', 'place', 'gps', 'conflict', 'skip'];
  const rows = [head.join(',')];
  state.plan.items.forEach((i) => {
    rows.push([i.id, i.source, i.target, i.bytes, i.action, i.reason, placeLabel(i.place), gpsLabel(i.gps), i.conflict || '', i.skip].map((v) => {
      const s = String(v);
      return /[",\n]/.test(s) ? '"' + s.replace(/"/g, '""') + '"' : s;
    }).join(','));
  });
  const blob = new Blob(['\ufeff' + rows.join('\n')], { type: 'text/csv;charset=utf-8' });
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = 'photosmith-plan.csv';
  a.click();
  URL.revokeObjectURL(a.href);
  toast('已导出 ' + state.plan.items.length + ' 条计划', 'success');
}

function openExecuteConfirm() {
  const sheet = $('#confirmSheet');
  if (!sheet) return;
  // 没有计划时不能弹出「即将复制 NaN 个文件」：先让用户去扫描。
  if (!state.plan || !state.plan.summary || !state.plan.summary.items) {
    toast('还没有计划，先执行一次扫描', 'warn');
    setView('organize', 'path');
    return;
  }
  const s = state.plan.summary;
  const { moved, bytes, roots, secs } = executionTotals();
  if (!moved) { toast('所有文件均已跳过', 'info'); return; }
  const c = $('#confirmCopy');
  if (c) {
    const targetText = roots.length > 1 ? roots.length + ' 个目标根' : esc(roots[0]);
    c.innerHTML = '即将' + (state.mode === 'move' ? '移动' : '复制') + ' <b>' + moved + '</b> 个文件，共 <b>' + fmtBytes(bytes) + '</b>，写入 '
      + targetText + '。' + (secs != null ? '预计 <b>' + fmtSec(secs) + '</b>。' : '')
      + (s.conflicts ? ' 其中 <b>' + s.conflicts + '</b> 个重名冲突已按你的选择处理。' : '')
      + ' 执行中可停止，已完成的部分不会回滚。';
  }
  sheet.hidden = false;
}
function closeExecuteConfirm() {
  const sheet = $('#confirmSheet');
  if (sheet) sheet.hidden = true;
}

// ---------- 初始化 ----------

function initAbout() {
  const dialog = $('#aboutDialog');
  const check = $('#checkUpdates');
  const status = $('#updateStatus');
  let pending;

  $('#aboutBtn').addEventListener('click', async () => {
    status.textContent = '点击「检查更新」才会连接 GitHub，不会自动下载或安装。';
    dialog.showModal();
    // 开发模式直接托管仓库的 ui/，只有发布包附带这两个文件。
    try {
      const response = await fetch('source.zip', { method: 'HEAD', cache: 'no-store' });
      if (response.ok) {
        $('#sourceHint').hidden = true;
        $('#bundleLinks').hidden = DESKTOP;
        $('#openBundle').hidden = !DESKTOP;
      }
    } catch (e) { /* 本地服务不可用时仍可查看许可说明。 */ }
  });
  if (DESKTOP) {
    $('#releaseLink').addEventListener('click', e => {
      e.preventDefault();
      postIpc('open_releases');
    });
    $('#openBundle').addEventListener('click', () => postIpc('open_bundle'));
  }

  function resetCheck() {
    pending = null;
    check.disabled = false;
    $('span', check).textContent = '检查更新';
  }

  dialog.addEventListener('close', () => {
    pending?.abort();
    resetCheck();
  });
  check.addEventListener('click', async () => {
    if (pending) return;
    const controller = new AbortController();
    pending = controller;
    check.disabled = true;
    $('span', check).textContent = '检查中…';
    status.textContent = '正在查询 GitHub 上的最新正式版…';
    const timer = setTimeout(() => controller.abort(), 8000);
    try {
      const message = await PhotoSmithUpdates.check($('#aboutVersion').textContent, controller.signal);
      if (pending === controller) status.textContent = message;
    } finally {
      clearTimeout(timer);
      if (pending === controller) resetCheck();
    }
  });
}

function initEvents() {
  const theme = (() => { try { return localStorage.getItem(THEME_KEY); } catch (e) { return null; } })();
  applyTheme(theme === 'dark' ? 'dark' : 'light');
  initAbout();
  const tt = $('#themeToggle');
  if (tt) tt.addEventListener('click', toggleTheme);

  document.addEventListener('click', (e) => {
    const stageBtn = e.target.closest('[data-stage-go]');
    if (stageBtn && stageAvailable(stageBtn.dataset.stageGo)) {
      setView('organize', stageBtn.dataset.stageGo);
      return;
    }
    const viewBtn = e.target.closest('[data-view]');
    if (viewBtn) setView(viewBtn.dataset.view);
    const rulesBtn = e.target.closest('[data-open-rules], #edit-rule-button, #plan-edit-rule, #nav-rules');
    if (rulesBtn) { e.preventDefault(); openRules(); }
  });

  const primary = $('#primaryAction');
  if (primary) {
    primary.addEventListener('click', () => {
      if (state.running) { setView('organize', 'exec'); return; }
      if (state.planLoaded) { setView('organize', 'plan'); return; }
      startScan();
    });
  }

  const rescan = $('#rescanBtn');
  if (rescan) rescan.addEventListener('click', startScan);
  const planEmptyScan = $('#planEmptyScan');
  if (planEmptyScan) planEmptyScan.addEventListener('click', () => { setView('organize', 'path'); startScan(); });

  const detailBtn = $('#scanDetailBtn');
  if (detailBtn) {
    detailBtn.addEventListener('click', () => {
      const card = $('#summaryCard');
      if (!card) return;
      const opening = card.hidden;
      card.hidden = !opening;
      detailBtn.setAttribute('aria-expanded', String(opening));
    });
  }

  // 目录选择器
  $('#srcAdd').onclick = () => openPicker('source', state.source.length);
  $('#srcRemove').onclick = () => removeSource(0);
  const sb = $('#srcBrowse');
  if (sb) sb.addEventListener('click', (e) => { e.stopPropagation(); openPicker('source'); });
  const db = $('#dstBrowse');
  if (db) db.addEventListener('click', (e) => { e.stopPropagation(); openPicker('dest'); });
  $$('[data-route-browse]').forEach((btn) => {
    btn.addEventListener('click', (e) => {
      e.stopPropagation();
      openPicker('route-' + btn.dataset.routeBrowse);
    });
  });
  const pc = $('#pickerClose');
  if (pc) pc.addEventListener('click', closePicker);
  const pcan = $('#pickerCancel');
  if (pcan) pcan.addEventListener('click', closePicker);
  const pok = $('#pickerSelect');
  if (pok) pok.addEventListener('click', confirmPicker);
  const pup = $('#pickerUp');
  if (pup) pup.addEventListener('click', () => {
    const cur = pickerState.current;
    if (!cur) return;
    // Windows 路径用反斜杠：只按 / 匹配会让「上一级」永远匹配不到，直接跳回盘符列表。
    const parent = cur.replace(/[\\/][^\\/]+[\\/]?$/, '') || '';
    loadPicker(parent === cur ? '' : parent);
  });
  const pgo = $('#pickerGo');
  if (pgo) pgo.addEventListener('click', () => {
    const v = $('#pickerInput');
    loadPicker(v ? v.value : '');
  });
  const pin = $('#pickerInput');
  if (pin) pin.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') loadPicker(pin.value);
  });
  const bov = $('#browseOverlay');
  if (bov) bov.addEventListener('click', (e) => { if (e.target === bov) closePicker(); });

  // 另存为
  const saveAs = $('#rulesSaveAs');
  if (saveAs) saveAs.addEventListener('click', openSaveAs);
  const saCancel = $('#saCancel');
  if (saCancel) saCancel.addEventListener('click', closeSaveAs);
  const saSave = $('#saSave');
  if (saSave) saSave.addEventListener('click', confirmSaveAs);
  const saLayer = $('#saveAsLayer');
  if (saLayer) saLayer.addEventListener('click', (e) => { if (e.target === saLayer) closeSaveAs(); });

  // 高级选项
  const advBtn = $('#advBtn');
  if (advBtn) {
    advBtn.addEventListener('click', (e) => {
      const card = $('#advCard');
      if (!card) return;
      const opening = card.hidden;
      card.hidden = !opening;
      e.currentTarget.setAttribute('aria-expanded', String(opening));
      if (opening) {
        openAdvPanel();
        card.scrollIntoView({ behavior: matchMedia('(prefers-reduced-motion: reduce)').matches ? 'instant' : 'smooth', block: 'start' });
      }
    });
  }
  const advSave = $('#advSave');
  if (advSave) advSave.addEventListener('click', saveAdvPanel);
  const advCancel = $('#advCancel');
  if (advCancel) advCancel.addEventListener('click', () => {
    const card = $('#advCard');
    if (card) card.hidden = true;
    const b = $('#advBtn');
    if (b) b.setAttribute('aria-expanded', 'false');
  });
  const extAll = $('#extAll');
  if (extAll) extAll.addEventListener('click', () => {
    advDraft.extensions = [];
    renderExtGrid();
  });
  const extNone = $('#extNone');
  if (extNone) extNone.addEventListener('click', () => {
    // 一个都不选没有意义（引擎会当成「全部」），这里保底留 jpg
    advDraft.extensions = ['jpg'];
    renderExtGrid();
  });

  const recalc = $('#recalcBtn');
  if (recalc) recalc.addEventListener('click', recalcPlan);
  const exportBtn = $('#exportBtn');
  if (exportBtn) exportBtn.addEventListener('click', exportCSV);
  const execBtn = $('#executeBtn');
  if (execBtn) execBtn.addEventListener('click', () => (state.running ? setView('organize', 'exec') : openExecuteConfirm()));
  const cc = $('#confirmCancel');
  if (cc) cc.addEventListener('click', closeExecuteConfirm);
  const cs = $('#confirmStart');
  if (cs) cs.addEventListener('click', startApply);

  const stopBtn = $('#stopBtn');
  if (stopBtn) stopBtn.addEventListener('click', () => {
    openDialog({
      title: '停止执行？',
      body: '已写入的 <b>' + state.processed + '</b> 个文件会保留，未完成的项留在计划里，可再次执行续传。',
      ok: '停止',
      onOk: stopApply,
    });
  });
  const retryBtn = $('#retryBtn');
  if (retryBtn) {
    retryBtn.addEventListener('click', () => {
      state.execTab = 'fail';
      updateExecTabs();
      renderExecRows();
    });
  }

  $$('.tab[data-exec-tab]').forEach((t) => t.addEventListener('click', () => {
    state.execTab = t.dataset.execTab;
    updateExecTabs();
    renderExecRows();
  }));

  $$('.nav-item[data-view]').forEach((n) => n.addEventListener('click', () => setView(n.dataset.view)));

  // 去重
  const dr = $('#dedupeRescan');
  if (dr) dr.addEventListener('click', runDedupe);
  $('#dedupeStartBtn').addEventListener('click', runDedupe);

  const simToggle = $('#similarityToggle');
  const thrField = $('#thresholdField');
  if (simToggle) {
    simToggle.checked = state.similarity;
    simToggle.addEventListener('change', () => {
      state.similarity = simToggle.checked;
      if (thrField) thrField.hidden = !state.similarity;
      if (state.similarity) {
        toast('已启用相似图检测 · 会额外解码每张图，云盘上更慢', 'info');
      }
    });
  }
  const thr = $('#similarityThreshold');
  const thrVal = $('#thresholdValue');
  if (thr) {
    thr.value = state.similarityThreshold;
    if (thrVal) thrVal.textContent = state.similarityThreshold;
    thr.addEventListener('input', () => {
      state.similarityThreshold = +thr.value;
      if (thrVal) thrVal.textContent = thr.value;
    });
  }
  const auto = $('#autoSelectBtn');
  if (auto) auto.addEventListener('click', () => {
    state.reviewChecks.clear();
    state.dedupeGroups.forEach((g) => g.files.forEach((f) => {
      if (g.tier === 3 && !f.keep && !state.dupMoved.has(f.path)) state.reviewChecks.add(f.path);
    }));
    renderDedupe();
    toast('已按建议勾选 ' + state.reviewChecks.size + ' 项', 'info');
  });
  const cmpClear = $('#cmpClear');
  if (cmpClear) cmpClear.addEventListener('click', () => { state.dedupeCompare = []; renderDedupe(); });
  const rvc = $('#rvClear');
  if (rvc) rvc.addEventListener('click', () => { state.reviewChecks.clear(); renderDedupe(); });
  const rvm = $('#rvMove');
  if (rvm) rvm.addEventListener('click', moveSelectedDuplicates);

  // 隔离区
  const ce = $('#clearExpired');
  if (ce) ce.addEventListener('click', async () => {
    ce.disabled = true;
    try {
      const preview = await API.trashExpire(true);
      if (!preview.removed) {
        toast('没有需要清理的过期文件', 'info');
        await loadTrash();
        return;
      }
      openDialog({
        title: '彻底删除 ' + preview.removed + ' 个过期文件？',
        body: '将永久删除这些文件，预计释放 <b>' + fmtBytes(preview.bytes) + '</b>。这个操作不可撤销。',
        ok: '彻底删除',
        onOk: async () => {
          try {
            const r = await API.trashExpire(false);
            toast('已清理 ' + r.removed + ' 个 · 释放 ' + fmtBytes(r.bytes), 'warn');
            await loadTrash();
          } catch (e) { toast('清理失败: ' + e.message, 'danger'); }
        },
      });
    } catch (e) {
      toast('读取过期清理预览失败: ' + e.message, 'danger');
    } finally {
      renderQuarantine();
    }
  });
  const qbc = $('#qbarClear');
  if (qbc) qbc.addEventListener('click', () => { state.qChecked.clear(); renderQuarantine(); });
  const qbr = $('#qbarRestore');
  if (qbr) qbr.addEventListener('click', async () => {
    const ids = Array.from(state.qChecked);
    const remaining = new Set();
    let restored = 0;
    for (const id of ids) {
      try { await API.trashRestore(id); restored += 1; }
      catch (e) { remaining.add(id); }
    }
    state.qChecked = remaining;
    await loadTrash();
    toast('已恢复 ' + restored + ' 个文件' + (remaining.size ? '，' + remaining.size + ' 个失败' : ''), remaining.size ? 'warn' : 'success');
  });
  const qbd = $('#qbarDelete');
  if (qbd) qbd.addEventListener('click', () => {
    openDialog({
      title: '彻底删除 ' + state.qChecked.size + ' 个文件？',
      body: '删除后无法恢复。',
      ok: '彻底删除',
      onOk: async () => {
        const ids = Array.from(state.qChecked);
        const remaining = new Set();
        let purged = 0;
        for (const id of ids) {
          try { await API.trashPurge(id); purged += 1; }
          catch (e) { remaining.add(id); }
        }
        state.qChecked = remaining;
        await loadTrash();
        toast('已删除 ' + purged + ' 个' + (remaining.size ? '，' + remaining.size + ' 个失败' : ''), 'warn');
      },
    });
  });
  $$('.q-tab').forEach((t) => t.addEventListener('click', () => {
    state.quarantineTab = t.dataset.qtab;
    renderQuarantine();
  }));

  // 规则编辑器
  const ro = $('#rulesOverlay');
  if (ro) {
    ro.addEventListener('click', (e) => { if (e.target === ro) closeRules(); });
    ro.addEventListener('keydown', (e) => {
      if (!e.ctrlKey || e.target.matches('input, textarea')) return;
      if (e.key.toLowerCase() === 'z') { e.preventDefault(); e.shiftKey ? redoRule() : undoRule(); }
      if (e.key.toLowerCase() === 'y') { e.preventDefault(); redoRule(); }
    });
  }
  const rc = $('#rulesClose');
  if (rc) rc.addEventListener('click', closeRules);
  const ps = $('#presetSelect');
  if (ps) {
    ps.innerHTML = PRESETS.map((x) => '<option value="' + esc(x.id) + '">' + esc(x.name) + '</option>').join('');
    ps.addEventListener('change', () => {
      const p = PRESETS.find((x) => x.id === ps.value);
      if (p) applyPresetToState(p);
    });
  }
  $('#clearTokens').addEventListener('click', () => mutateRule(() => {
    editor.directories = [];
    editor.selection = null;
    editor.active = { kind: 'linear', insert: linearItems().length };
  }));
  $('#addSlash').addEventListener('click', () => insertLinearParts([slashPart()]));
  $('#addText').addEventListener('click', () => {
    insertLinearParts([textPart('文本')]);
    if (editor.selection) startTextEdit(editor.selection.index);
  });
  $('#undoRule').addEventListener('click', undoRule);
  $('#redoRule').addEventListener('click', redoRule);
  $('#partLeft').addEventListener('click', () => moveSelectedPart('left'));
  $('#partRight').addEventListener('click', () => moveSelectedPart('right'));
  $('#partUp').addEventListener('click', () => moveSelectedPart('up'));
  $('#partDown').addEventListener('click', () => moveSelectedPart('down'));
  const pta = $('#previewToggleAll');
  if (pta) pta.addEventListener('click', () => {
    const allOpen = editor.previewDirs.every((id) => !editor.previewCollapsed.has(id));
    if (allOpen) editor.previewDirs.forEach((id) => editor.previewCollapsed.add(id));
    else editor.previewCollapsed.clear();
    renderPreview();
  });

  // 规则保存
  const saveBtn = $('#rulesSave');
  if (saveBtn) saveBtn.addEventListener('click', () => saveRule());
  const cancelBtn = $('#rulesCancel');
  if (cancelBtn) cancelBtn.addEventListener('click', closeRules);

  // 对话框
  const dlc = $('#dlCancel');
  if (dlc) dlc.addEventListener('click', closeDialog);
  const dlo = $('#dlOk');
  if (dlo) dlo.addEventListener('click', () => {
    const fn = dialogOnOk;
    closeDialog();
    if (fn) fn();
  });
  const layer = $('#dialogLayer');
  if (layer) layer.addEventListener('click', (e) => { if (e.target === layer) closeDialog(); });

  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      closeDialog();
      closeRules();
      closeExecuteConfirm();
      closePicker();
      closeSaveAs();
    }
  });

  // 配置下拉
  // 上方三个复选框（含子目录 / 校验 / 配对）也落盘
  const bindToggle = (sel, apply) => {
    const el = $(sel);
    if (!el) return;
    el.addEventListener('change', async () => {
      try {
        const cfg = await API.config();
        apply(cfg, el.checked);
        await saveConfig(cfg);
      } catch (e) {
        el.checked = !el.checked;
        toast('保存失败: ' + e.message, 'danger');
      }
    });
  };
  bindToggle('#optSubdirs', (c, v) => { c.recursive = v; });
  bindToggle('#optVerify', (c, v) => { c.verify = c.verify || {}; c.verify.mode = v ? 'header' : 'none'; });
  bindToggle('#optPair', (c, v) => { c.pair_raw_jpeg = v; });

  // 移动 / 复制 分段
  $$('#modeSeg button').forEach((btn) => {
    btn.addEventListener('click', async () => {
      renderMode(btn.dataset.mode);
      const mode = btn.dataset.mode || (btn.textContent.includes('复制') ? 'copy' : 'move');
      try {
        const cfg = await API.config();
        cfg.mode = mode;
        await saveConfig(cfg);
        state.mode = mode;
      } catch (e) {
        renderMode(state.mode);
        toast('保存模式失败: ' + e.message, 'danger');
      }
    });
  });

  const cs2 = $('#configSelect');
  if (cs2) {
    cs2.innerHTML = PRESETS.map((p) => '<option value="' + esc(p.id) + '">' + esc(p.name) + '</option>').join('');
    cs2.value = state.configId || 'custom';
    cs2.addEventListener('change', async () => {
      const preset = PRESETS.find((x) => x.id === cs2.value);
      if (!preset) return;
      // 「自定义」是进入编辑器的入口，取消时必须保留上一次保存的路径与文件名。
      if (preset.id === 'custom') {
        updateRuleUI();
        openRules();
        return;
      }
      applyPresetToState(preset);
      if (!(await saveRule())) updateRuleUI();
    });
  }

  // 地点命名开关联动：没开命名时联网开关直接禁用。
  const pnToggle = $('#optPlaceNaming');
  const poToggle = $('#optPlaceOnline');
  if (pnToggle && poToggle) {
    pnToggle.addEventListener('change', () => {
      poToggle.disabled = !pnToggle.checked;
      if (!pnToggle.checked) poToggle.checked = false;
    });
  }

  // 路径输入框：回车或失焦时写进配置。之前只是显示用的 input，改了不生效，
  // 用户会以为保存了——这是最容易误导人的一类假交互。
  const commitPath = async (el, key) => {
    if (!el) return;
    const raw = (el.value || '').trim();
    if (!raw) return;
    const before = key === 'source' ? (state.source[0] || '') : (state.destination || '');
    if (raw === before) return;
    try {
      const cfg = await API.config();
      if (key === 'source') cfg.source[0] = raw;
      else cfg.destination = raw;
      await saveConfig(cfg);
      await loadState();
      toast((key === 'source' ? '源' : '目标') + '文件夹已更新 · 重新扫描生效', 'success');
    } catch (e) {
      toast('保存路径失败: ' + e.message, 'danger');
      el.value = before;
    }
  };
  const sp2 = $('#srcPath');
  if (sp2) {
    sp2.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); sp2.blur(); } });
    sp2.addEventListener('blur', () => commitPath(sp2, 'source'));
  }
  const dp2 = $('#dstPath');
  if (dp2) {
    dp2.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); dp2.blur(); } });
    dp2.addEventListener('blur', () => commitPath(dp2, 'destination'));
  }

  // 桌面由 Tao 提供真实路径；Electron 等浏览器外壳用 File.path 走同一保存入口。
  let dropPending = false;
  const acceptDroppedSource = async (path) => {
    const sp = $('#srcPath');
    if (!sp || dropPending) return;
    const before = state.source[0] || '';
    dropPending = true;
    try {
      await API.browse(path, true);
      sp.value = path;
      await commitPath(sp, 'source');
    } catch (e) {
      sp.value = before;
      toast('拖入目录失败: ' + e.message, 'danger');
    } finally {
      dropPending = false;
    }
  };
  window.__photosmithNativeDrop = acceptDroppedSource;
  window.__photosmithNativeDragState = (over) => {
    const el = $('#dropStrip');
    if (el) el.classList.toggle('is-over', over);
  };

  const strip = $('#dropStrip');
  if (strip) {
    strip.addEventListener('click', () => openPicker('source'));
    if (DESKTOP) {
      $('#dropTitle').textContent = '拖入照片文件夹';
      $('#dropHint').textContent = '或点击这里选择源文件夹';
    }
    strip.addEventListener('dragover', (e) => { e.preventDefault(); strip.classList.add('is-over'); });
    strip.addEventListener('dragleave', () => strip.classList.remove('is-over'));
    strip.addEventListener('drop', (e) => {
      e.preventDefault();
      strip.classList.remove('is-over');
      if (DESKTOP) return;
      const f = e.dataTransfer.files && e.dataTransfer.files[0];
      if (f && f.path) acceptDroppedSource(f.path);
      else toast('当前浏览器无法提供本机目录路径，请点击「浏览」选择', 'info');
    });
  }
}

function currentRulePayload() {
  syncEditorRule();
  return { directories: editor.tokens.slice(), filename: editor.template };
}
function currentRuleCheckpoint(presetId) {
  return { payload: currentRulePayload(), snapshot: ruleSnapshot(), presetId: presetId || editor.presetId };
}
function checkpointChanged(point) {
  return ruleSnapshot() !== point.snapshot;
}
async function validateEditorRule(payload) {
  const snapshot = ruleSnapshot();
  const result = await API.layoutPreview(payload || currentRulePayload());
  if (ruleSnapshot() === snapshot) {
    editor.previewResult = result;
    editor.previewStale = false;
    editor.previewError = '';
    renderPreview();
    renderValidation();
  }
  return result.valid;
}
async function saveRule(checkpoint) {
  const point = checkpoint || currentRuleCheckpoint();
  try {
    if (!(await validateEditorRule(point.payload))) return false;
    if (checkpointChanged(point)) { toast('草稿已变化，请重新校验后再保存', 'warn'); return false; }
    const cfg = await API.config();
    if (checkpointChanged(point)) { toast('草稿已变化，请重新校验后再保存', 'warn'); return false; }
    cfg.layout.directories = point.payload.directories.slice();
    cfg.layout.filename = point.payload.filename;
    await saveConfig(cfg);
    state.ruleTokens = point.payload.directories.slice();
    state.ruleTemplate = point.payload.filename;
    const p = PRESETS.find((x) => x.id === point.presetId);
    state.configId = point.presetId;
    state.configName = p ? p.name : point.presetId.startsWith('custom:') ? point.presetId.slice(7) : '自定义规则';
    updateRuleUI();
    if (checkpointChanged(point)) {
      toast('已保存校验时的版本，当前修改尚未保存', 'warn');
      return true;
    }
    closeRules();
    toast('规则已保存 · 重新扫描后生效', 'success');
    return true;
  } catch (e) {
    toast('保存失败: ' + e.message, 'danger');
    return false;
  }
}

async function boot() {
  try {
    await loadUserPresets();
    await loadState();
    await loadPlan();
    await loadTrash();
  } catch (e) {
    toast('连接引擎失败: ' + e.message, 'danger');
  }
  state.booted = true;
  updatePrimary();
  renderExec();
  renderDedupe();
  renderQuarantine();
  updateTaskbar();
  initEvents();

  // 深链接受两套名字：工作区（organize / dedupe / quarantine）与
  // 整理内部阶段（path / plan / exec / complete）。阶段名映射到整理工作区，
  // 这样旧的 ?view=plan、?view=exec 链接仍然可用。
  const wanted = new URLSearchParams(location.search).get('view');
  const stageAlias = { plan: 'plan', exec: 'exec', complete: 'complete', path: 'path' };
  const workspace = ['dedupe', 'quarantine'].includes(wanted) ? wanted : 'organize';
  setView(workspace, stageAlias[wanted] || null);
}

if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot);
else boot();

// ---------- 桌面窗口外壳（无边框） ----------

// 桌面外壳会在文档创建时注入这个标记；浏览器里没有，保持原样。
const DESKTOP = window.__PHOTOSMITH_DESKTOP__ === true || typeof window.ipc !== 'undefined';

// 不能叫 `ipc`：wry 用 Object.defineProperty 在全局挂了不可配置的 window.ipc，
// 顶层再声明同名函数会直接 SyntaxError，整个脚本不执行。
function postIpc(msg) {
  if (!DESKTOP) return;
  try { window.ipc.postMessage(msg); } catch (e) {}
}

function isMaximized() {
  return document.documentElement.dataset.maximized === '1';
}

function syncMaxIcon() {
  const icon = $('#winMaxIcon');
  if (!icon) return;
  icon.innerHTML = '<use href="#' + (isMaximized() ? 'i-win-restore' : 'i-win-max') + '"/>';
  const btn = $('#winMax');
  if (btn) btn.title = isMaximized() ? '还原' : '最大化';
}

function initDesktopShell() {
  if (!DESKTOP) return;
  document.documentElement.dataset.desktop = '1';
  if (!document.documentElement.dataset.maximized) document.documentElement.dataset.maximized = '0';

  const bar = $('#titlebar');
  const controls = $('#winControls');
  const tbRight = $('.titlebar-right');
  if (tbRight) tbRight.hidden = false;
  if (controls) controls.hidden = false;
  if (bar) bar.classList.add('is-desktop');

  syncMaxIcon();
  new MutationObserver(syncMaxIcon).observe(document.documentElement, {
    attributes: true,
    attributeFilter: ['data-maximized'],
  });

  const min = $('#winMin');
  const max = $('#winMax');
  const close = $('#winClose');
  if (min) min.addEventListener('click', () => postIpc('minimize'));
  if (max) max.addEventListener('click', () => postIpc('maximize'));
  if (close) close.addEventListener('click', () => postIpc('close'));

  // 拖动：标题栏空白处按住拖动；双击切换最大化。按钮和输入框不触发。
  if (bar) {
    bar.addEventListener('mousedown', (e) => {
      if (e.button !== 0) return;
      if (e.target.closest('button, input, select, a, .conn, .win-controls')) return;
      if (e.detail === 2) postIpc('maximize');
      else postIpc('drag_window');
    });
  }

  // 边缘拉伸：沿窗口四边/四角按下即开始缩放，悬停换光标。
  const EDGE = 6;
  const dirAt = (x, y) => {
    const w = window.innerWidth, h = window.innerHeight;
    const left = x < EDGE, right = x > w - EDGE, top = y < EDGE, bottom = y > h - EDGE;
    if (top && left) return 'nw';
    if (top && right) return 'ne';
    if (bottom && left) return 'sw';
    if (bottom && right) return 'se';
    if (top) return 'n';
    if (bottom) return 's';
    if (left) return 'w';
    if (right) return 'e';
    return null;
  };

  let lastCursor = null;
  document.addEventListener('mousemove', (e) => {
    const dir = isMaximized() ? null : dirAt(e.clientX, e.clientY);
    if (dir !== lastCursor) {
      lastCursor = dir;
      postIpc('cursor:' + e.clientX + ',' + e.clientY);
    }
  });

  document.addEventListener('mousedown', (e) => {
    if (e.button !== 0 || isMaximized()) return;
    const dir = dirAt(e.clientX, e.clientY);
    if (dir) {
      e.preventDefault();
      postIpc('resize:' + e.clientX + ',' + e.clientY);
    }
  }, true);
}

if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', initDesktopShell);
else initDesktopShell();

// ---------- 目录选择器 ----------

let pickerState = {
  mode: 'source', // source | dest | route-*
  request: 0,
  current: '',
  dirsOnly: false,
  onPick: null,
};

function openPicker(mode, sourceIndex = 0) {
  pickerState.sourceIndex = sourceIndex;
  pickerState.mode = mode;
  const routeType = mode.startsWith('route-') ? mode.slice(6) : '';
  const routeInput = routeType ? $(ROUTE_INPUTS[routeType]) : null;
  pickerState.dirsOnly = mode === 'dest' || !!routeType;
  pickerState.current = mode === 'source'
    ? (state.source[sourceIndex] || '')
    : (routeInput && routeInput.value.trim() ? routeInput.value.trim() : state.destination);
  const ov = $('#browseOverlay');
  if (!ov) return;
  ov.hidden = false;
  const title = $('#pickerTitle');
  if (title) {
    title.textContent = mode === 'source'
      ? '选择源文件夹'
      : routeType ? '选择' + (ROUTE_LABELS[routeType] || '') + '分流文件夹' : '选择目标文件夹';
  }
  const hint = $('#pickerHint');
  if (hint) {
    hint.textContent = routeType
      ? '命中「' + (ROUTE_LABELS[routeType] || '') + '」类型的文件会写入这个目标根。'
      : mode === 'source'
        ? '选相机卡的 DCIM 目录，或任意存放散乱照片的文件夹'
        : '整理后的照片会按规则写入这里。云盘挂载盘也可以选';
  }
  const input = $('#pickerInput');
  if (input) input.value = pickerState.current;
  loadPicker(pickerState.current);
}

function closePicker() {
  pickerState.request++;
  const ov = $('#browseOverlay');
  if (ov) ov.hidden = true;
}

async function loadPicker(p) {
  const list = $('#pickerList');
  const input = $('#pickerInput');
  if (!list) return;
  const request = ++pickerState.request;
  pickerState.current = '';
  $('#pickerSelect').disabled = true;
  list.innerHTML = '<div class="picker-empty">读取中…</div>';
  if (input) input.value = p || '';

  let data;
  try {
    data = await API.browse(p || '', pickerState.dirsOnly);
    if (request !== pickerState.request) return;
  } catch (e) {
    if (request !== pickerState.request) return;
    list.innerHTML = '<div class="picker-empty">读取失败：' + esc(e.message) + '</div>';
    return;
  }

  pickerState.current = data.path || '';
  $('#pickerSelect').disabled = !pickerState.current;
  if (input) input.value = pickerState.current;
  if (!pickerState.current) {
    // 只更新当前盘符行，避免每次获取盘符后再次打开根目录造成循环请求。
    API.drives().then((drives) => {
      if (request !== pickerState.request) return;
      state.drives = Object.fromEntries(drives.map((d) => [d.path, d.kind]));
      $$('[data-pick-path]', list).forEach((row) => {
        const kind = state.drives[row.dataset.pickPath];
        const badge = $('.p-badge', row);
        if (!badge || !kind) return;
        badge.className = 'p-badge ' + (kind === 'cloud_mount' ? 'cloud' : kind === 'local' ? 'local' : '');
        badge.textContent = kind === 'cloud_mount' ? '云盘' : kind === 'removable' ? '相机卡' : kind === 'network_share' ? '网络盘' : '本地';
      });
    }).catch(() => {});
  }

  if (!data.entries.length) {
    list.innerHTML = '<div class="picker-empty">这个文件夹是空的</div>';
  } else {
    list.innerHTML = data.entries.map((e) => {
      const isDrive = !data.path; // 根层是盘符列表
      const ico = e.is_dir ? (isDrive ? 'i-drive' : 'i-folder') : 'i-image';
      let badge = '';
      if (isDrive) {
        const kind = (state.drives || {})[e.path];
        if (kind === 'cloud_mount') badge = '<span class="p-badge cloud">云盘</span>';
        else if (kind === 'removable') badge = '<span class="p-badge" style="background:var(--warn-soft);color:var(--warn-ink)">可移动</span>';
        else badge = '<span class="p-badge local">本地</span>';
      }
      const meta = e.is_dir ? '' : fmtBytes(e.size || 0);
      return '<button class="picker-row' + (e.is_dir ? ' is-dir' : '') + (isDrive ? ' is-drive' : '') + '"'
        + ' data-pick-path="' + esc(e.path) + '" data-pick-dir="' + (e.is_dir ? '1' : '0') + '">'
        + '<svg class="ico"><use href="#' + ico + '"/></svg>'
        + '<span class="p-name">' + esc(e.name) + '</span>' + badge
        + '<span class="p-meta">' + meta + '</span></button>';
    }).join('');

    $$('[data-pick-path]', list).forEach((btn) => {
      btn.addEventListener('click', () => {
        if (btn.dataset.pickDir === '1') loadPicker(btn.dataset.pickPath);
      });
    });
  }

  const cnt = $('#pickerCount');
  if (cnt) {
    const n = data.entries.filter((e) => e.is_dir).length;
    cnt.textContent = n + ' 个文件夹 · ' + (data.media_count || 0) + ' 个媒体文件';
  }
}

async function confirmPicker() {
  const p = pickerState.current;
  if (!p) { toast('请先选一个文件夹', 'warn'); return; }

  const routeType = pickerState.mode.startsWith('route-') ? pickerState.mode.slice(6) : '';
  if (routeType) {
    const input = $(ROUTE_INPUTS[routeType]);
    if (input) input.value = p;
    closePicker();
    return;
  }

  try {
    const cfg = await API.config();
    if (pickerState.mode === 'source') {
      if (pickerState.sourceIndex === cfg.source.length) cfg.source.push(p);
      else cfg.source[pickerState.sourceIndex] = p;
    } else cfg.destination = p;
    await saveConfig(cfg);
    closePicker();
    await loadState();
    toast('路径已保存 · 重新扫描生效', 'success');
  } catch (e) {
    toast('保存路径失败: ' + e.message, 'danger');
  }
}

// ---------- 另存为命名配置 ----------

function openSaveAs() {
  const layer = $('#saveAsLayer');
  if (!layer) return;
  const n = $('#saName');
  const note = $('#saNote');
  if (n) n.value = state.configName && state.configName !== '自定义规则' ? state.configName : '';
  if (note) note.value = '';
  layer.hidden = false;
  if (n) n.focus();
}

function closeSaveAs() {
  const layer = $('#saveAsLayer');
  if (layer) layer.hidden = true;
}

async function confirmSaveAs() {
  const nameEl = $('#saName');
  const noteEl = $('#saNote');
  const name = nameEl ? nameEl.value.trim() : '';
  if (!name) { toast('请填写配置名', 'warn'); return; }

  const point = currentRuleCheckpoint('custom:' + name);
  if (!point.payload.directories.length) { toast('目录结构不能为空', 'warn'); return; }
  if (!(await validateEditorRule(point.payload))) return;
  if (checkpointChanged(point)) { toast('草稿已变化，请重新校验后再保存', 'warn'); return; }
  try {
    await API.savePreset({
      name,
      directories: point.payload.directories.slice(),
      filename: point.payload.filename,
      note: noteEl ? noteEl.value.trim() : '',
    });
    if (checkpointChanged(point)) {
      await loadUserPresets();
      closeSaveAs();
      toast('命名预设已保存，当前修改尚未应用', 'warn');
      return;
    }
    const saved = await saveRule(point);
    if (!saved) {
      await loadUserPresets();
      closeSaveAs();
      return;
    }
    const changed = checkpointChanged(point);
    await loadUserPresets();
    closeSaveAs();
    if (!changed) {
      closeRules();
      toast('已保存配置「' + name + '」', 'success');
    }
  } catch (e) {
    toast('保存失败: ' + e.message, 'danger');
  }
}

async function loadUserPresets() {
  try {
    const list = await API.presets();
    state.userPresets = list || [];
    // 把用户配置追加到两个下拉里
    const extra = state.userPresets
      .filter((p) => !PRESETS.some((x) => x.name === p.name))
      .map((p) => ({ id: 'custom:' + p.name, name: p.name, tokens: p.directories.slice(), tpl: p.filename, desc: p.note || '自定义配置' }));

    const sel = $('#configSelect');
    if (sel) {
      const keep = sel.value;
      sel.innerHTML = PRESETS.map((p) => '<option value="' + esc(p.id) + '">' + esc(p.name) + '</option>').join('')
        + extra.map((p) => '<option value="' + esc(p.id) + '">' + esc(p.name) + '</option>').join('');
      sel.value = keep;
    }
    const ps = $('#presetSelect');
    if (ps) {
      const keep = ps.value;
      ps.innerHTML = PRESETS.map((p) => '<option value="' + esc(p.id) + '">' + esc(p.name) + '</option>').join('')
        + extra.map((p) => '<option value="' + esc(p.id) + '">' + esc(p.name) + '</option>').join('');
      ps.value = keep;
    }
    // 合并到 PRESETS 供查找
    extra.forEach((p) => {
      if (!PRESETS.some((x) => x.id === p.id)) PRESETS.push(p);
    });
  } catch (e) {}
}

// ---------- 高级选项 ----------

const EXT_CATALOG = [
  { ext: 'jpg', kind: 'JPEG' }, { ext: 'jpeg', kind: 'JPEG' }, { ext: 'png', kind: 'PNG' },
  { ext: 'heic', kind: 'HEIC' }, { ext: 'heif', kind: 'HEIF' }, { ext: 'webp', kind: 'WebP' },
  { ext: 'tif', kind: 'TIFF' }, { ext: 'tiff', kind: 'TIFF' }, { ext: 'gif', kind: 'GIF' },
  { ext: 'bmp', kind: 'BMP' }, { ext: 'avif', kind: 'AVIF' },
  { ext: 'dng', kind: 'RAW' }, { ext: 'arw', kind: 'RAW' }, { ext: 'cr2', kind: 'RAW' },
  { ext: 'cr3', kind: 'RAW' }, { ext: 'nef', kind: 'RAW' }, { ext: 'nrw', kind: 'RAW' },
  { ext: 'rw2', kind: 'RAW' }, { ext: 'raf', kind: 'RAW' }, { ext: 'orf', kind: 'RAW' },
  { ext: 'pef', kind: 'RAW' }, { ext: 'srw', kind: 'RAW' }, { ext: '3fr', kind: 'RAW' },
  { ext: 'mp4', kind: '视频' }, { ext: 'mov', kind: '视频' }, { ext: 'avi', kind: '视频' },
  { ext: 'mkv', kind: '视频' }, { ext: 'mts', kind: '视频' }, { ext: 'm2ts', kind: '视频' },
];

const ROUTE_TYPES = ['raw', 'image', 'video', 'other'];
const ROUTE_LABELS = { raw: 'RAW', image: '图片', video: '视频', other: '其他' };
const ROUTE_INPUTS = { raw: '#optRouteRaw', image: '#optRouteImage', video: '#optRouteVideo', other: '#optRouteOther' };

let advDraft = {
  extensions: [],
  minBytes: 0,
  keywords: [],
  noExif: 'use_created',
  parseDate: true,
  read: 16,
  write: 4,
  retry: 5,
  verifyMode: 'header',
  deviceRules: [],
  routes: { raw: '', image: '', video: '', other: '' },
};

function renderExtGrid() {
  const grid = $('#extGrid');
  if (!grid) return;
  grid.innerHTML = EXT_CATALOG.map((e) => {
    const on = advDraft.extensions.length === 0 || advDraft.extensions.includes(e.ext);
    return '<label class="ext-item"><input type="checkbox" data-ext="' + e.ext + '"' + (on ? ' checked' : '') + '>'
      + '.' + e.ext + '<span class="ext-kind">' + e.kind + '</span></label>';
  }).join('');

  $$('[data-ext]', grid).forEach((cb) => {
    cb.addEventListener('change', () => {
      const all = EXT_CATALOG.map((e) => e.ext);
      // 从「全部」（空数组）状态切换时，先把全部填进去
      if (advDraft.extensions.length === 0) advDraft.extensions = all.slice();
      const ext = cb.dataset.ext;
      if (cb.checked) {
        if (!advDraft.extensions.includes(ext)) advDraft.extensions.push(ext);
      } else {
        advDraft.extensions = advDraft.extensions.filter((x) => x !== ext);
      }
      // 全选时归零，与引擎「空 = 全部」语义一致
      if (advDraft.extensions.length === all.length) advDraft.extensions = [];
      updateExtCount();
    });
  });
  updateExtCount();
}

function updateExtCount() {
  const el = $('#extCount');
  if (!el) return;
  const total = EXT_CATALOG.length;
  const n = advDraft.extensions.length === 0 ? total : advDraft.extensions.length;
  el.textContent = n + ' / ' + total;
}

function openAdvPanel() {
  // 从服务端配置初始化草稿
  API.config().then((cfg) => {
    advDraft = {
      extensions: (cfg.filters && cfg.filters.extensions) ? cfg.filters.extensions.slice() : [],
      minBytes: (cfg.filters && cfg.filters.min_bytes) || 0,
      keywords: (cfg.filters && cfg.filters.exclude_keywords) ? cfg.filters.exclude_keywords.slice() : [],
      noExif: cfg.on_no_exif_time || 'use_created',
      parseDate: cfg.try_parse_date_from_filename !== false,
      read: (cfg.concurrency && cfg.concurrency.read) || 16,
      write: (cfg.concurrency && cfg.concurrency.write) || 4,
      retry: (cfg.retry && cfg.retry.max_attempts) || 5,
      verifyMode: (cfg.verify && cfg.verify.mode) || 'header',
      placeNaming: !!(cfg.location_naming && cfg.location_naming.enabled),
      placeOnline: !!(cfg.location_naming && cfg.location_naming.enabled && !cfg.location_naming.offline_only),
      deviceRules: Array.isArray(cfg.device_rules) ? cfg.device_rules.slice() : [],
      routes: ROUTE_TYPES.reduce((acc, type) => {
        const hit = (Array.isArray(cfg.routes) ? cfg.routes : []).find((r) => r.file_type === type);
        acc[type] = hit ? hit.destination : '';
        return acc;
      }, {}),
    };
    const minEl = $('#optMinBytes');
    if (minEl) minEl.value = advDraft.minBytes;
    const kwEl = $('#optKeywords');
    if (kwEl) kwEl.value = advDraft.keywords.join(', ');
    const neEl = $('#optNoExif');
    if (neEl) neEl.value = advDraft.noExif;
    const pEl = $('#optParseDate');
    if (pEl) pEl.checked = advDraft.parseDate;
    const rEl = $('#optRead');
    if (rEl) rEl.value = advDraft.read;
    const wEl = $('#optWrite');
    if (wEl) wEl.value = advDraft.write;
    const rtEl = $('#optRetry');
    if (rtEl) rtEl.value = advDraft.retry;
    const vmEl = $('#optVerifyMode');
    if (vmEl) vmEl.value = advDraft.verifyMode;
    const drEl = $('#optDeviceRules');
    if (drEl) drEl.value = advDraft.deviceRules.map((r) => r.match + ' => ' + r.class).join(String.fromCharCode(10));
    const pnEl = $('#optPlaceNaming');
    if (pnEl) pnEl.checked = advDraft.placeNaming;
    const poEl = $('#optPlaceOnline');
    if (poEl) {
      poEl.checked = advDraft.placeOnline;
      poEl.disabled = !advDraft.placeNaming;
    }
    ROUTE_TYPES.forEach((type) => {
      const el = $(ROUTE_INPUTS[type]);
      if (el) el.value = advDraft.routes[type] || '';
    });
    renderExtGrid();
  }).catch(() => renderExtGrid());
}

async function saveAdvPanel() {
  const minEl = $('#optMinBytes');
  const kwEl = $('#optKeywords');
  const neEl = $('#optNoExif');
  const pEl = $('#optParseDate');
  const rEl = $('#optRead');
  const wEl = $('#optWrite');
  const rtEl = $('#optRetry');
  const vmEl = $('#optVerifyMode');

  try {
    const cfg = await API.config();
    cfg.filters = cfg.filters || {};
    cfg.filters.extensions = advDraft.extensions.slice();
    cfg.filters.min_bytes = Math.max(0, parseInt(minEl ? minEl.value : '0', 10) || 0);
    cfg.filters.exclude_keywords = (kwEl ? kwEl.value : '')
      .split(/[,，]/)
      .map((s) => s.trim())
      .filter(Boolean);
    cfg.on_no_exif_time = neEl ? neEl.value : 'use_created';
    cfg.try_parse_date_from_filename = pEl ? pEl.checked : true;
    cfg.concurrency = cfg.concurrency || {};
    cfg.concurrency.read = Math.min(64, Math.max(1, parseInt(rEl ? rEl.value : '16', 10) || 16));
    cfg.concurrency.write = Math.min(64, Math.max(1, parseInt(wEl ? wEl.value : '4', 10) || 4));
    cfg.retry = cfg.retry || {};
    cfg.retry.max_attempts = Math.min(20, Math.max(1, parseInt(rtEl ? rtEl.value : '5', 10) || 5));
    cfg.verify = cfg.verify || {};
    cfg.verify.mode = vmEl ? vmEl.value : 'header';
    const drEl = $('#optDeviceRules');
    const classes = { camera: 'camera', phone: 'phone', drone: 'drone', action_cam: 'action_cam', other: 'other', 相机: 'camera', 手机: 'phone', 无人机: 'drone', 运动相机: 'action_cam', 其他: 'other' };
    cfg.device_rules = (drEl ? drEl.value : '').split(String.fromCharCode(10)).map((s) => s.trim()).filter(Boolean).map((line) => {
      const at = line.lastIndexOf('=>');
      if (at <= 0) throw new Error('设备规则格式应为：正则 => 类别');
      const matcher = line.slice(0, at).trim();
      const label = line.slice(at + 2).trim();
      if (!matcher || !classes[label]) throw new Error('设备规则无效: ' + line);
      return { match: matcher, class: classes[label] };
    });

    const pnEl = $('#optPlaceNaming');
    const poEl = $('#optPlaceOnline');
    cfg.location_naming = cfg.location_naming || {};
    cfg.location_naming.enabled = pnEl ? pnEl.checked : false;
    // 没开地点命名时联网开关没有意义，强制回落到离线。
    cfg.location_naming.offline_only = !(cfg.location_naming.enabled && poEl && poEl.checked);

    const routes = [];
    ROUTE_TYPES.forEach((type) => {
      const el = $(ROUTE_INPUTS[type]);
      const dest = el ? el.value.trim() : '';
      if (dest) routes.push({ file_type: type, destination: dest });
    });
    cfg.routes = routes;

    await saveConfig(cfg);
    state.routes = routes.slice();
    const card = $('#advCard');
    if (card) card.hidden = true;
    const ab = $('#advBtn');
    if (ab) ab.setAttribute('aria-expanded', 'false');
    const n = advDraft.extensions.length === 0 ? EXT_CATALOG.length : advDraft.extensions.length;
    toast('设置已保存 · ' + n + ' 种格式' + (routes.length ? ' · ' + routes.length + ' 条分流' : ''), 'success');
  } catch (e) {
    toast('保存失败: ' + e.message, 'danger');
  }
}
