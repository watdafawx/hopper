import test from 'node:test';
import assert from 'node:assert/strict';
import { plainError, eulaNeeded } from '../src/lib/plainError.js';

test('raw http statuses become sentences', () => {
  assert.match(plainError('POST /v1/mods: http status: 404'), /doesn't have/);
  assert.match(plainError('GET x: http status: 503'), /on its end/);
  assert.match(plainError('http status: 429'), /too many requests/);
  assert.match(plainError('a: b: http status: 403'), /turned the request down/);
  assert.doesNotMatch(plainError('POST /v1/mods: http status: 404'), /http|POST/);
});

test('connection failures become one sentence', () => {
  for (const raw of ['GET https://x: io: timed out', 'error sending request for url (https://x)', 'dns error: failed to lookup address']) {
    assert.match(plainError(raw), /^Couldn't connect/);
  }
});

test('sentences pass through', () => {
  for (const s of ['Accept the Minecraft EULA to start this server.', "That server isn't there.", '']) assert.equal(plainError(s), s);
  assert.equal(plainError(null), '');
});

test('the EULA refusal is recognised', () => {
  assert.ok(eulaNeeded('Accept the Minecraft EULA to start this server.'));
  assert.ok(!eulaNeeded('Port 25565 is in use'));
});

test('a file another program holds is said plainly', () => {
  assert.equal(plainError('rename world: The process cannot access the file. (os error 32)'), "rename world: it's open in another program. Close that program, then try again.");
});
