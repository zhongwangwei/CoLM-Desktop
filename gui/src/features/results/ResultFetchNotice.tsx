import { useState } from 'react';
import { Button, Notice } from '../../components/ui';
import { askChoice } from '../../lib/confirm';
import { invoke } from '../../lib/ipc';
import { formatBytes } from '../../lib/model-tidy';
import type { ResultFetch } from '../../lib/types';

export async function chooseResultDestination(en: boolean, all: boolean) {
  const warning = all
    ? en
      ? 'Full history replaces the local history for this run.\n\n'
      : '取回全部历史会替换本机这次运行的历史目录。\n\n'
    : '';
  const answer = await askChoice(
    warning +
      (en
        ? 'CoLM saves the results in the run folder for local analysis. You can also save a copy of the NetCDF files and available logs in a new folder at a location you choose. This uses extra disk space.'
        : '运行目录保留一份结果，供本机分析。选择“同时另存到…”会多占一份空间，在指定位置新建文件夹，保存 NetCDF 文件和日志，不覆盖已有文件。'),
    {
      title: en ? 'Where should results be saved?' : '选择本机保存位置',
      alternativeLabel: en ? 'Run folder only' : '仅存到运行目录',
      confirmLabel: en ? 'Also save to…' : '同时另存到…',
    },
  );
  return answer === false ? null : answer === true;
}

export function fetchSummary(result: ResultFetch, en: boolean) {
  const scope = result.partial
    ? en
      ? 'Selected history'
      : '部分历史'
    : en
      ? 'Full history'
      : '完整历史';
  // Older CLIs count all directory entries, including files from previous partial fetches.
  const count = result.downloaded_files ?? (result.partial ? result.subset?.files : undefined);
  return [
    en ? `${scope} saved locally` : `${scope}已取回本机`,
    count !== undefined && (en ? `${count} NetCDF file(s)` : `${count} 个 NetCDF 文件`),
    result.downloaded_bytes !== undefined && formatBytes(result.downloaded_bytes),
    result.saved_dir && (en ? 'Copy saved' : '已另存一份'),
    result.save_error && (en ? 'Copy failed' : '另存失败'),
  ]
    .filter(Boolean)
    .join(' · ');
}

export default function ResultFetchNotice({
  receipt,
  localRun,
  en,
}: {
  receipt?: ResultFetch;
  localRun?: { path: string; files?: number };
  en: boolean;
}) {
  const [error, setError] = useState('');
  const [saving, setSaving] = useState(false);
  const [copy, setCopy] = useState<{ saved_dir: string; files: number }>();
  const path = receipt?.history_dir || receipt?.run_case || localRun?.path;
  const run = receipt?.run_case || localRun?.path;
  if (!path || !run) return null;
  const saved = copy?.saved_dir || receipt?.saved_dir;
  async function openFolder(folder: string) {
    setError('');
    try {
      await invoke('open_path', { path: folder });
    } catch (e) {
      setError(String(e));
    }
  }
  async function saveCopy() {
    if (saving) return;
    setSaving(true);
    setError('');
    try {
      const result = await invoke<{ saved_dir: string; files: number } | null>(
        'save_local_results',
        { case: run },
      );
      if (result) setCopy(result);
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  }
  const vars = receipt?.variables?.length ? receipt.variables : receipt?.subset?.variables;
  const logs = receipt?.logs ?? receipt?.fetched?.filter((name) => name.endsWith('.log'));
  const files = localRun?.files;
  return (
    <Notice tone={receipt ? 'success' : 'info'}>
      <div className="flex flex-wrap items-center gap-2">
        <strong>
          {receipt
            ? fetchSummary(
                copy ? { ...receipt, saved_dir: copy.saved_dir, save_error: undefined } : receipt,
                en,
              )
            : en
              ? 'Local run folder'
              : '本机运行目录'}
          {!receipt && files
            ? en
              ? ` · ${files} NetCDF file(s)`
              : ` · ${files} 个 NetCDF 文件`
            : ''}
        </strong>
        <Button onClick={() => void openFolder(path)}>{en ? 'Open folder' : '打开文件夹'}</Button>
        <Button disabled={saving} onClick={() => void saveCopy()}>
          {saving ? (en ? 'Saving…' : '正在另存…') : en ? 'Save local copy as…' : '另存本机结果…'}
        </Button>
      </div>
      {receipt?.server && (
        <div>
          {en ? 'Server' : '服务器'} {receipt.server}
          {receipt.job && ` · ${en ? 'Job' : '作业'} ${receipt.job}`}
        </div>
      )}
      {receipt?.partial && !!vars?.length && (
        <div>
          {en ? 'Selected variables' : '选取变量'} · {vars.join(', ')}
        </div>
      )}
      <div className="select-text">
        {receipt?.history_dir ? 'NetCDF' : en ? 'Run folder' : '运行目录'} · {path}
      </div>
      {!!logs?.length && (
        <div>
          {en ? 'Logs in the run folder' : '运行目录中的日志'} · {logs.join(', ')}
        </div>
      )}
      {saved && (
        <div className="mt-2 flex flex-wrap items-center gap-2">
          <span className="select-text">
            {en ? 'Saved copy' : '另存位置'} · {saved}
            {copy && (en ? ` · ${copy.files} NetCDF file(s)` : ` · ${copy.files} 个 NetCDF 文件`)}
          </span>
          <Button onClick={() => void openFolder(saved)}>
            {en ? 'Open copy' : '打开另存目录'}
          </Button>
        </div>
      )}
      {!copy && receipt?.save_error && (
        <div role="alert">
          {en ? 'The run folder is ready, but the copy failed. ' : '运行目录已保存，另存失败。'}
          {receipt.save_error}
        </div>
      )}
      {error && <div role="alert">{error}</div>}
    </Notice>
  );
}
