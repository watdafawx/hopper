import { test } from 'node:test';
import assert from 'node:assert/strict';
import { inSettings, pageMatches, portCheckPath, searchTitle } from '../src/lib/serversettings.js';

test('a port is checked on the machine the server runs on', () => {
  assert.equal(portCheckPath('survival', 25565), '/servers/port-check?port=25565&skip=survival');
  // The node knows its server without the node's name in front.
  assert.equal(portCheckPath('a1b2:my server', 25570), '/servers/port-check?port=25570&skip=my%20server&node=a1b2');
});

test('a search finds pages by what is on them', () => {
  assert.ok(pageMatches('version', 'neof'));
  assert.ok(pageMatches('general', 'sleep'));
  assert.ok(!pageMatches('world', 'sleep'));
  assert.ok(!pageMatches('java', ''));
});

test('the heading counts what the search found', () => {
  assert.equal(searchTitle(2, 1, 'view'), '2 settings matching “view”');
  assert.equal(searchTitle(0, 1, 'neoforge'), '1 page matching “neoforge”');
  assert.equal(searchTitle(0, 0, 'zzz'), '0 settings matching “zzz”');
});

test('only another page asks about unsaved settings', () => {
  const home = '/server/survival/settings';
  assert.ok(inSettings('/server/survival/settings', home));
  assert.ok(inSettings('/server/survival/settings/version', home));
  assert.ok(!inSettings('/server/survival/console', home));
  assert.ok(!inSettings('/server/creative/settings', home));
  // The same server id on another panel is another server.
  assert.ok(!inSettings('/p/abc/server/survival/settings', home));
});
