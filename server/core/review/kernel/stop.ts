/** Cancel active reviewer turns, including prompts that are still starting. */
export async function stopReviewTurns(
  active: () => { id: string; status: string; booting?: boolean }[],
  cancel: (id: string) => Promise<void>,
  close: (id: string) => Promise<void>,
) {
  const sessions = new Set(active().map(session => session.id));
  const cancelled = new Map<string, string>();
  const pending = () => active().filter(session => sessions.has(session.id));
  for (let waited = 0; waited < 5000; waited += 250) {
    const running = pending();
    if (!running.length) break;
    for (const { id, status, booting } of running) {
      if (booting || cancelled.get(id) === status) continue;
      cancelled.set(id, status);
      await cancel(id).catch(() => undefined);
    }
    await new Promise<void>(resolve => setTimeout(resolve, 250));
  }
  for (const id of new Set(pending().map(session => session.id))) await close(id);
  return [...sessions];
}
