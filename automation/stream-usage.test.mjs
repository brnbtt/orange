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
    viewerJoins: 2, peakRooms: 1, peakViewers: 2, coverageMs: 120_000, busiestHour: 0,
  });
});

// A relay that is stopped mid-minute logs what it had, and its replacement
// starts partway through the same minute. Only spans crossing a boundary are bad.
test('counts the unfinished minute a stopping relay logs', () => {
  const values = { room_ms: 20_000, peak_rooms: 1, streams_started: 1 };
  const total = summarizeStreamUsage([
    sample('old', 60_000, 80_000, values), sample('new', 90_000, 120_000),
    sample('bad', 100_000, 130_000, values),
  ], 0, 240_000);
  assert.equal(total.streamsStarted, 1);
  assert.equal(total.roomMs, 20_000);
  assert.equal(total.coverageMs, 50_000);
});

test('finds the busiest local hour by combined viewer time, with the earliest hour winning ties', () => {
  const start = Date.parse('2026-12-03T03:00:00Z');
  const hourMs = 3_600_000;
  const minute = (instance, hour, index, ms) => {
    const from = start + hour * hourMs + index * 60_000;
    return sample(instance, from, from + 60_000, { viewer_ms: ms, peak_viewers: 2 });
  };
  const early = minute('a', 1, 0, 50_000);
  const rows = [minute('a', 8, 0, 120_000), minute('a', 1, 1, 50_000), early, early];
  assert.equal(summarizeStreamUsage(rows, start, start + 24 * hourMs).busiestHour, 8);
  rows.push(minute('b', 1, 0, 20_000));
  const summary = summarizeStreamUsage(rows, start, start + 24 * hourMs);
  assert.equal(summary.busiestHour, 1);
  assert.equal(summary.coverageMs, 180_000);
});

test('keeps quiet sampled minutes separate from missing and malformed data', () => {
  assert.equal(summarizeStreamUsage([], 0, 60_000), null);
  assert.equal(summarizeStreamUsage([sample('a', 0, 60_000, { room_ms: null })], 0, 60_000), null);
  assert.equal(summarizeStreamUsage([sample('a', 0, 60_000, { room_ms: '1' })], 0, 60_000), null);
  assert.equal(summarizeStreamUsage([sample('a', 0, 60_000, {
    room_ms: 10, peak_rooms: 1, watched_room_ms: 5, viewer_ms: 4, peak_viewers: 1,
  })], 0, 60_000), null);
  const quiet = summarizeStreamUsage([sample('a', 0, 60_000)], 0, 60_000);
  assert.equal(quiet.roomMs, 0);
  assert.equal(quiet.coverageMs, 60_000);
  assert.equal(quiet.busiestHour, null);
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
