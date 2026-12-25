// Errors for players. A failed web call can reach the screen as the library
// wrote it ("POST /v1/mods: http status: 404"). This turns those into a
// sentence of what happened and what to do. Text that already reads as a
// sentence passes through, so it is safe to wrap any message. The same rules
// as hopper-core's plain_error.rs: change both together.

const OFFLINE = ['timed out', 'timeout', 'dns error', 'failed to lookup address', 'connection refused', 'connection failed', 'error sending request', 'connection reset'];

/** `raw` for a player: a plain sentence for a raw network or HTTP error, else `raw` as it was. */
export function plainError(raw) {
  const text = String(raw ?? '');
  const code = Number((/http status:\s*(\d+)/.exec(text) || [])[1]);
  if (code) {
    if (code === 401 || code === 403) return 'The website turned the request down. Check the key or sign-in it needs, then try again.';
    if (code === 404 || code === 410) return "The website doesn't have what Hopper asked for. It may have been removed. Try again later.";
    if (code === 408 || code === 504) return 'The website took too long to answer. Try again in a moment.';
    if (code === 429) return 'The website says there were too many requests. Wait a minute, then try again.';
    if (code >= 500 && code <= 599) return 'The website had a problem on its end. Try again in a few minutes.';
    return "The website answered with something Hopper didn't expect. Try again later.";
  }
  const low = text.toLowerCase();
  if (OFFLINE.some((m) => low.includes(m))) return "Couldn't connect. Check your internet connection, then try again.";
  // Windows' own words for it, whatever language they are in.
  if (low.includes('(os error 32)')) {
    const at = text.lastIndexOf(': ');
    return `${at < 0 ? '' : `${text.slice(0, at)}: `}it's open in another program. Close that program, then try again.`;
  }
  return text;
}

/** What Start says when the Minecraft EULA isn't accepted (hosting::EULA_NEEDED). */
export const EULA_NEEDED = 'Accept the Minecraft EULA to start this server.';
export const eulaNeeded = (text) => String(text ?? '').includes(EULA_NEEDED);
