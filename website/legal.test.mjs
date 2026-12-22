import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';

const read = (name) => readFile(new URL(`./${name}`, import.meta.url), 'utf8');

test('public terms and privacy pages cross-link and provide the approved contact', async () => {
  const [terms, privacy] = await Promise.all([read('terms.html'), read('privacy.html')]);

  assert.match(terms, /<title>Terms of Service — Orange<\/title>/);
  assert.match(terms, /href="\/privacy\.html"/);
  assert.match(terms, /href="mailto:brnbtt@icloud\.com"/);
  assert.match(privacy, /<title>Privacy Policy — Orange<\/title>/);
  assert.match(privacy, /href="\/terms\.html"/);
  assert.match(privacy, /href="mailto:brnbtt@icloud\.com"/);
});

test('privacy page describes actual data flows and current retention behavior', async () => {
  const privacy = await read('privacy.html');

  for (const statement of [
    'identify',
    'custom friend ordering is stored locally',
    'audio and video travel directly between peers',
    'not automatically uploaded',
    'up to three recent filtered diagnostic logs',
    'no automatic expiration configured',
    'stores one record with your Discord account ID, the newest Orange version',
    'Sign-in, profile, and app version records have no automatic expiry',
    'These totals include people who are not signed in',
    'Signing out does not delete it',
    'Hide from co-viewers',
    'normally one every five seconds and up to four a second',
  ]) {
    assert.ok(privacy.toLowerCase().includes(statement.toLowerCase()), `privacy page missing: ${statement}`);
  }
});

test('legal pages are static and prohibit inline or remote script loading', async () => {
  for (const name of ['terms.html', 'privacy.html']) {
    const page = await read(name);
    assert.match(page, /script-src 'none'/, `${name} must not load script`);
    assert.doesNotMatch(page, /<script\b/i, `${name} must not include script elements`);
    assert.match(page, /href="\/styles\.css"/);
  }
});
