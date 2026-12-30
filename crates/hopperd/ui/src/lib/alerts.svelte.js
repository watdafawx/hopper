// Alerts (crash, low TPS, drive nearly full, PC nearly out of memory) and the
// latest TPS of each server, polled while any part of the page shows them.
import { api, post } from './api.js';
import { alertShows } from './nodes.js';

export const alerts = $state({ active: [], tps: {}, no_tps: {}, settings: null });

let timer = null;
let users = 0;

export async function refreshAlerts() {
  try {
    Object.assign(alerts, await api('/alerts', { home: true }));
  } catch {
    // signed out or offline: keep the last look
  }
}

/** Starts polling; call the returned function to stop. */
export function watchAlerts() {
  users++;
  if (users === 1) {
    refreshAlerts();
    timer = setInterval(() => document.hidden || refreshAlerts(), 15000);
  }
  return () => {
    users--;
    if (!users) {
      clearInterval(timer);
      timer = null;
    }
  };
}

export async function dismissAlert(a) {
  try {
    // A node's alert (`node` set) is hidden on this panel only.
    await post('/alerts/dismiss', { server_id: a.server_id, kind: a.kind, node: a.node || '' }, { home: true });
  } finally {
    refreshAlerts();
  }
}

/** Alerts about one server, plus those about the machine it runs on (drives,
 * memory); for '' (the Overview), every machine's. */
export const alertsFor = (id) => alerts.active.filter((a) => alertShows(a, id));

/** An alert's text on the server's own page, where its name needn't be said again. */
export function alertNote(a) {
  const lead = `**${a.server}** `;
  const t = (a.text.startsWith(lead) ? a.text.slice(lead.length) : a.text).replace(/\*\*/g, '');
  return t.charAt(0).toUpperCase() + t.slice(1);
}

/** Says nothing the crash notice and header don't: just that it crashed. */
export const plainCrash = (a) => a.kind === 'crash' && /^Crashed( \(exit code -?\d+\))?$/.test(alertNote(a));
