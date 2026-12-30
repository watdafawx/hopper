// What a choice setting's dropdown lists, the same as desktop's
// (config_view.rs): the values the file names, the value it has now when
// that isn't one of them, and "Custom…", which opens the text field.

/** The "Custom…" entry's value: no config value has this character. */
export const CUSTOM = '\u0001custom';

/** [{ value, label }] for `e` set to `value`. */
export function choiceOptions(e, value) {
  const values = [...new Set(e.choices?.length ? e.choices : e.allowed || [])];
  if (!values.includes(value)) values.push(value);
  const label = (v) => (v === '' ? '(empty)' : v === (e.default_value ?? e.default) ? `${v} · default` : v);
  return [...values.map((v) => ({ value: v, label: label(v) })), { value: CUSTOM, label: 'Custom…' }];
}
