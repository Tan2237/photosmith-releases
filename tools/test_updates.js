// SPDX-FileCopyrightText: 2026 TanYu
// SPDX-License-Identifier: AGPL-3.0-only

'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const { check } = require('../ui/updates.js');

function mockCheck(t, tag, extras = {}, status = 200, current = '0.1.1') {
  const { signal } = new AbortController();
  const fetch = t.mock.method(globalThis, 'fetch', async () => ({
    status, ok: status === 200,
    json: async () => ({ tag_name: tag, draft: false, prerelease: false, ...extras })
  }));
  return check(current, signal).then(message => {
    assert.equal(fetch.mock.callCount(), 1);
    assert.deepEqual(fetch.mock.calls[0].arguments, [
      'https://api.github.com/repos/Tan2237/photosmith-releases/releases/latest',
      { signal, credentials: 'omit', referrerPolicy: 'no-referrer', cache: 'no-store', redirect: 'error' }
    ]);
    return message;
  });
}

for (const [tag, expected] of [
  ['v0.1.10', /发现新版本 v0\.1\.10/], ['0.2.0', /发现新版本/], ['v1.0.0', /发现新版本/],
  ['0.1.1', /已是最新/], ['v0.1.0', /比公开的正式版更新/],
  ['v0.1.2-beta', /无法识别/], ['0.01.2', /无法识别/], ['v1.0.0<script>', /无法识别/],
  ['999999999999999999.0.0', /无法识别/], [null, /无法识别/]
]) {
  test('版本比较 ' + tag, async t => assert.match(await mockCheck(t, tag), expected));
}

for (const flag of ['prerelease', 'draft']) {
  test('跳过 ' + flag, async t => assert.match(await mockCheck(t, 'v1.0.0', { [flag]: true }), /无法识别/));
}

for (const [status, expected] of [[404, /无法判断/], [403, /限制/], [429, /限制/], [502, /稍后再试/]]) {
  test('GitHub ' + status, async t => assert.match(await mockCheck(t, null, {}, status), expected));
}

test('无法识别本地版本时不联网', async t => {
  const fetch = t.mock.method(globalThis, 'fetch', async () => {});
  assert.match(await check('', new AbortController().signal), /当前版本/);
  assert.equal(fetch.mock.callCount(), 0);
});

test('断网和超时', async t => {
  t.mock.method(globalThis, 'fetch', async () => { throw new Error('断网'); });
  const ctrl = new AbortController();
  assert.match(await check('0.1.1', ctrl.signal), /检查失败/);
  ctrl.abort();
  assert.match(await check('0.1.1', ctrl.signal), /检查超时/);
});
