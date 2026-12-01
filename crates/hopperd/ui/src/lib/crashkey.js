// What a closed "The server crashed" notice is remembered by (in this
// browser, see `closeKey` in Notice.svelte): the server and the crash (its
// report and when it happened). A new crash has another report or time, so
// the notice shows again; the same crash stays closed. Desktop's
// `crash_notice_key` (server_crash.rs).
export function crashCloseKey(serverId, crash) {
  if (!crash) return '';
  return `hopper.crash-closed.${serverId}.${crash.when}.${String(crash.source || '').replaceAll('\\', '/')}`;
}
