import assert from 'node:assert/strict';
import test from 'node:test';
import { collectStreamUsage, summarizeStreamUsage } from './stream-usage.mjs';

const workspace = '10000000-0000-4000-8000-000000000001';
const sample = (instance, start_ms, end_ms, values = {}) => ({
  instance, start_ms, end_ms, room_ms: '0', viewer_ms: '0', watched_room_ms: '0',
  streams_started: '0', viewer_joins: '0', peak_rooms: '0', peak_viewers: '0', ...values,
});

test('weights room and viewer time, deduplicates samples and unions coverage', () => {
  const room = sample('old', 0, 60_000, { room_ms: '45000', peak_rooms: '1', streams_started: '1' });
  const twoViewers = sample('new', 20_000, 60_000, {
    room_ms: '30000', watched_room_ms: '30000', viewer_ms: '45000',
    peak_rooms: '1', peak_viewers: '2', streams_started: '1', viewer_joins: '2',
  });
  assert.deepEqual(summarizeStreamUsage([
    twoViewers, room, room, sample('new', 120_000, 180_000),
  ], 0, 240_000), {
    roomMs: 75_000, watchedRoomMs: 30_000, viewerMs: 45_000, streamsStarted: 2,
    viewerJoins: 2, peakRooms: 1, peakViewers: 2, coverageMs: 120_000,
  });
});

test('keeps quiet sampled minutes separate from missing and malformed data', () => {
  assert.equal(summarizeStreamUsage([], 0, 60_000), null);
  assert.equal(summarizeStreamUsage([sample('a', 0, 60_000, { room_ms: null })], 0, 60_000), null);
  assert.equal(summarizeStreamUsage([sample('a', 0, 60_000, { room_ms: '1' })], 0, 60_000), null);
  const quiet = summarizeStreamUsage([sample('a', 0, 60_000)], 0, 60_000);
  assert.equal(quiet.roomMs, 0);
  assert.equal(quiet.coverageMs, 60_000);
});

test('scopes the query to the relay and selected calendar interval', () => {
  const options = { workspace, appName: 'orange-relay', start: new Date(0), end: new Date(60_000) };
  assert.equal(collectStreamUsage({ ...options, runAz(args) {
    assert.ok(args.includes('1970-01-01T00:00:00.000Z/1970-01-01T01:01:00.000Z'));
    const query = args.at(-1);
    assert.match(query, /ContainerAppName_s == 'orange-relay'/);
    assert.match(query, /start_ms >= 0 and end_ms <= 60000/);
    return [sample('a', 0, 60_000)];
  } }).coverageMs, 60_000);
  assert.equal(collectStreamUsage({ ...options, runAz() { return []; } }), null);
  assert.throws(() => collectStreamUsage({ ...options, runAz() { throw new Error('unavailable'); } }), /unavailable/);
});
