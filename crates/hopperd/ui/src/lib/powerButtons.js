// The header's three power controls. Each is '' when it works now, else why
// not (its tooltip). They always show. Desktop decides the same way
// (server_state::Power). `cant`: why none of them can be used at all.
export function powerButtons(server, { cant = '', blocked = '' } = {}) {
  const p = server.progress;
  const up = ['running', 'starting', 'stopping'].includes(server.state);
  // The slot still says what the server last was.
  if (cant) return { stops: up, main: cant, restart: cant, kill: cant };
  const stopping = server.state === 'stopping' || p?.kind === 'stop';
  const restart = !up ? "The server isn't running"
    : stopping ? "It's stopping"
    : server.state === 'starting' || p ? 'Wait until it has started'
    : '';
  return {
    stops: up,
    main: up ? (stopping ? 'Already stopping' : '') : blocked,
    restart,
    kill: up ? '' : "The server isn't running",
  };
}
