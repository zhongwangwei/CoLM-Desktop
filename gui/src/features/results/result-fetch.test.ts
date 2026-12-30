import assert from 'node:assert/strict';
import test from 'node:test';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { setConfirmHost } from '../../lib/confirm';
import ResultFetchNotice, { chooseResultDestination, fetchSummary } from './ResultFetchNotice';

test('a partial download reports this transfer, the history directory and actual logs', () => {
  const receipt = {
    server: 'land02',
    job: 'job-8',
    run_case: '/local/run',
    history_dir: '/local/run/out/site/history',
    partial: true,
    downloaded_files: 2,
    history_files: 40,
    downloaded_bytes: 2048,
    variables: ['Tair', 'Rainf'],
    logs: ['colm.log'],
    subset: { out: '/server/tmp-subset', files: 3 },
  };
  const html = renderToStaticMarkup(createElement(ResultFetchNotice, { receipt, en: false }));
  assert.match(html, /部分历史已取回本机 · 2 个 NetCDF 文件 · 2 KB/);
  for (const part of [
    '打开文件夹',
    'land02',
    'job-8',
    receipt.history_dir,
    'Tair, Rainf',
    'colm.log',
  ])
    assert.ok(html.includes(part), part);
  assert.doesNotMatch(html, /40 个|3 个|server\/tmp-subset|mkinidata.log/);
});

test('legacy replies never mistake the folder total for partial downloads', () => {
  const reply = { run_case: '/local', partial: true, history_files: 5, subset: { files: 1 } };
  assert.match(fetchSummary(reply, true), /Selected history saved locally · 1 NetCDF/);
  assert.doesNotMatch(fetchSummary({ ...reply, subset: null }, false), /5 个/);
  const html = renderToStaticMarkup(
    createElement(ResultFetchNotice, { en: true, localRun: { path: '/existing', files: 4 } }),
  );
  assert.match(html, /Local run folder · 4 NetCDF/);
  assert.match(html, /Open folder/);
  assert.match(html, /\/existing/);
});

test('the location prompt distinguishes cancellation, a managed download and an additional copy', async () => {
  try {
    for (const [answer, saveCopy] of [
      [false, null],
      ['alternative', false],
      [true, true],
    ] as const) {
      setConfirmHost((request) => {
        assert.equal(request.title, '选择本机保存位置');
        assert.match(request.message, /替换本机/);
        assert.equal(request.alternativeLabel, '仅存到运行目录');
        assert.equal(request.confirmLabel, '同时另存到…');
        request.resolve(answer);
      });
      assert.equal(await chooseResultDestination(false, true), saveCopy);
    }
  } finally {
    setConfirmHost(null);
  }
});

test('saved copies and failed copies leave the managed download accessible', () => {
  const receipt = { run_case: '/local', history_dir: '/local/out/Abs/history', partial: false };
  const render = (more: object) =>
    renderToStaticMarkup(
      createElement(ResultFetchNotice, { en: false, receipt: { ...receipt, ...more } }),
    );
  const saved = render({ saved_dir: '/external/Abs-results-2' });
  assert.match(saved, /打开另存目录/);
  assert.ok(saved.includes('/external/Abs-results-2'));
  const failed = render({ save_error: 'Disk full' });
  assert.match(failed, /完整历史已取回本机/);
  assert.match(failed, /另存失败。Disk full/);
  assert.match(failed, /另存本机结果/);
  assert.doesNotMatch(failed, /打开另存目录/);
});
