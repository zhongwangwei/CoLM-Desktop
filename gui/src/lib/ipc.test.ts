import test from 'node:test';
import assert from 'node:assert/strict';

// 运行中的算例不能被改：改运行位置、改输出目录这类单个 `dir`/`caseDir` 参数的命令原来不在清单里。
test('writes to a running case are refused whatever the directory argument is called', async () => {
  const calls: string[] = [];
  (globalThis as { window?: unknown }).window = {
    __TAURI__: {
      core: {
        invoke: async (command: string) => {
          calls.push(command);
          return null;
        },
      },
      event: { listen: async () => () => {} },
    },
  };
  const { invoke, bindRunningTargets } = await import('./ipc');
  bindRunningTargets(() => new Set(['/p/running']));
  await assert.rejects(invoke('set_case_run_host', { dir: '/p/running', host: null }));
  await assert.rejects(
    invoke('redirect_output_dir', { caseDir: '/p/running', targetDir: '/elsewhere' }),
  );
  await assert.rejects(
    invoke('set_field_batch', { dirs: ['/p/running'], path: 'DEF_USE_BGC', value: '.true.' }),
  );
  await assert.rejects(
    invoke('cdr_save_config', { caseDir: '/p/running', configJson: '{}' }),
    /正在运行|is running/,
  );
  await assert.rejects(
    invoke('history_export', { format: 'json', out: '/tmp/out' }),
    /unexpected argument/,
  );
  await assert.rejects(
    invoke('export_case_yaml', { caseDir: '/p/idle', outPath: '/tmp/out' }),
    /unexpected argument/,
  );
  await assert.rejects(
    invoke('init_yaml_template', { kind: 'latlon', outPath: '/tmp/out' }),
    /unexpected argument/,
  );
  await assert.rejects(invoke('import_yaml_config', { outDir: '/tmp/out' }), /unexpected argument/);
  await invoke('set_case_run_host', { dir: '/p/idle', host: null });
  assert.deepEqual(calls, ['set_case_run_host']);
});
