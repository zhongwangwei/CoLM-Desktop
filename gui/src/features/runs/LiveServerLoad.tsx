import { useEffect, useRef, useState } from 'react';
import { invoke } from '../../lib/ipc';
import ServerLoadPanel from './ServerLoadPanel';
import { startServerLoad, type ServerLoad } from './server-load';

/** The server status panel that reads by itself: once per chosen server, again on Refresh. */
export default function LiveServerLoad({
  host,
  partition,
  en,
}: {
  host: string;
  partition?: string;
  en: boolean;
}) {
  const [reading, setReading] = useState<{
    host?: string;
    at?: number;
    load?: ServerLoad;
    error?: string;
  }>({});
  const [busy, setBusy] = useState(false);
  // 来回切换服务器时，慢的那次回答不能盖住当前服务器的。
  const current = useRef(host);
  const request = useRef<ReturnType<typeof startServerLoad> | null>(null);
  current.current = host;
  async function refresh(interactive = false) {
    const target = host;
    request.current?.cancel();
    const generation = startServerLoad(invoke, target, interactive);
    request.current = generation;
    const isCurrent = () => current.current === target && request.current === generation;
    setBusy(true);
    try {
      const load = await generation.result;
      if (isCurrent()) setReading(load ? { host: target, at: Date.now(), load } : { host: target });
    } catch (error) {
      if (isCurrent()) setReading({ host: target, at: Date.now(), error: String(error) });
    } finally {
      if (isCurrent()) setBusy(false);
      if (request.current === generation) request.current = null;
    }
  }
  useEffect(() => {
    const pendingRequest = request;
    if (host) void refresh(false);
    return () => {
      pendingRequest.current?.cancel();
      pendingRequest.current = null;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [host]);
  const mine = reading.host === host;
  return (
    <ServerLoadPanel
      host={host}
      load={mine ? reading.load : undefined}
      error={mine ? reading.error : undefined}
      at={mine ? reading.at : undefined}
      busy={busy}
      partition={partition}
      en={en}
      onRefresh={() => void refresh(true)}
    />
  );
}
