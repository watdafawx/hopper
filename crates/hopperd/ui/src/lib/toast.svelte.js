export const toast = $state({ text: '', bad: false, action: null });

let timer;

/** `action`: { label, run } puts a button in the toast; a toast that asks something stays longer. */
export function say(text, bad = false, action = null) {
  toast.text = String(text ?? '');
  toast.bad = bad;
  toast.action = action;
  clearTimeout(timer);
  // Problems stay longer, and long lines get time to be read.
  const ms = (bad ? 6000 : 3000) + Math.max(0, toast.text.length - 80) * 30;
  timer = setTimeout(hush, action ? 20000 : Math.min(ms, 12000));
}

/** Puts the message away now. */
export function hush() {
  clearTimeout(timer);
  toast.text = '';
  toast.action = null;
}
