// SPDX-FileCopyrightText: 2026 TanYu
// SPDX-License-Identifier: AGPL-3.0-only

'use strict';

// 标签和版本只用于比较和显示，下载地址始终由本地界面确定。
const PhotoSmithUpdates = (() => {
  function parse(version) {
    const match = typeof version === 'string' && /^v?(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.exec(version);
    if (!match) return null;
    const parts = match.slice(1).map(Number);
    return parts.every(Number.isSafeInteger) ? parts : null;
  }

  async function check(current, signal) {
    const local = parse(current);
    if (!local) return '无法识别当前版本，请在官方发布页核对。';
    try {
      const response = await fetch('https://api.github.com/repos/Tan2237/photosmith-releases/releases/latest', {
        signal, credentials: 'omit', referrerPolicy: 'no-referrer', cache: 'no-store', redirect: 'error'
      });
      if (response.status === 404) return '暂未查到公开发行版，无法判断是否有更新。';
      if (response.status === 403 || response.status === 429) return 'GitHub 暂时限制了访问，请稍后再试。';
      if (!response.ok) return 'GitHub 暂时无法提供版本信息，请稍后再试。';
      const release = await response.json();
      const remote = parse(release?.tag_name);
      if (!remote || release.draft !== false || release.prerelease !== false) {
        return '无法识别正式版信息，请在官方发布页核对。';
      }
      const i = remote.findIndex((part, index) => part !== local[index]);
      if (i < 0) return '当前已是最新正式版。';
      if (remote[i] < local[i]) return '当前版本比公开的正式版更新。';
      return '发现新版本 v' + remote.join('.') + '，可前往官方发布页免费下载。';
    } catch (error) {
      if (signal.aborted) return '检查超时，请稍后再试。';
      return '检查失败，请检查网络或稍后再试。';
    }
  }

  return { check };
})();

if (typeof module !== 'undefined') module.exports = PhotoSmithUpdates;
