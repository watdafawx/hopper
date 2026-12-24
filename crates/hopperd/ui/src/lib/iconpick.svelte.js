// The "Change icon" picker's state (IconPicker.svelte, mounted once in Shell).
import { target } from './api.js';

export const iconPick = $state({ server: null, panel: null });

/** `panel`: the panel the server is on (left out: the one whose page is open). */
export function openIconPicker(server, panel = target.panel) {
  iconPick.panel = panel;
  iconPick.server = server;
}
