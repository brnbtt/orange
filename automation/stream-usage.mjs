const MINUTE_MS = 60_000;
const HOUR_MS = 60 * MINUTE_MS;
const PREFIX = '[orange_usage_v1] ';
const COUNTERS = {
  roomMs: 'room_ms',
  viewerMs: 'viewer_ms',
  watchedRoomMs: 'watched_room_ms',
  streamsStarted: 'streams_started',
  viewerJoins: 'viewer_joins',
  peakRooms: 'peak_rooms',
  peakViewers: 'peak_viewers',
};

function integer(value) {
  if (typeof value !== 'number' && (typeof value !== 'string' || !/^\d+$/.test(value))) return null;
  const number = Number(value);
  return Number.isSafeInteger(number) && number >= 0 ? number : null;
}

export function summarizeStreamUsage(rows, start, end) {
  if (!Array.isArray(rows)) return null;
  const samples = new Map();
  for (const row of rows) {
    const from = integer(row?.start_ms);
    const until = integer(row?.end_ms);
    if (from === null || until === null || from < start || until > end ||
        until <= from || Math.floor(from / MINUTE_MS) !== Math.floor((until - 1) / MINUTE_MS) ||
        typeof row.instance !== 'string' || !row.instance) continue;

    const counters = Object.fromEntries(Object.entries(COUNTERS).map(([field, key]) => [field, integer(row[key])]));
    if (Object.values(counters).includes(null) ||
        counters.watchedRoomMs > Math.min(counters.roomMs, counters.viewerMs) ||
        counters.roomMs > counters.peakRooms * (until - from) ||
        counters.viewerMs > counters.peakViewers * (until - from)) continue;
    samples.set(`${row.instance}:${from}:${until}`, { from, until, counters });
  }
  if (!samples.size) return null;

  const total = { coverageMs: 0, ...Object.fromEntries(Object.keys(COUNTERS).map((field) => [field, 0])) };
  const viewerMsByHour = new Map();
  let coveredThrough = start;
  for (const { from, until, counters } of [...samples.values()].sort((a, b) => a.from - b.from)) {
    // Two Azure revisions can briefly overlap. Sum their actual room time,
    // but measure telemetry coverage as the union of clock intervals.
    total.coverageMs += Math.max(0, until - Math.max(from, coveredThrough));
    coveredThrough = Math.max(coveredThrough, until);
    for (const [field, value] of Object.entries(counters)) {
      total[field] = field.startsWith('peak') ? Math.max(total[field], value) : total[field] + value;
    }
    // Samples stay inside one clock minute, so each falls within one report hour.
    const hour = Math.floor((from - start) / HOUR_MS);
    viewerMsByHour.set(hour, (viewerMsByHour.get(hour) ?? 0) + counters.viewerMs);
  }
  let busiestHour = null;
  let mostViewerMs = 0;
  for (const [hour, viewerMs] of viewerMsByHour) {
    // Keep the earlier hour on ties and leave a quiet day without a peak hour.
    if (viewerMs > mostViewerMs) {
      mostViewerMs = viewerMs;
      busiestHour = hour;
    }
  }
  return { ...total, busiestHour };
}

export function collectStreamUsage({ workspace, appName, start, end, runAz }) {
  if (!/^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/i.test(workspace ?? '') ||
      !/^[a-z][a-z0-9-]{0,62}[a-z0-9]$/.test(appName ?? '')) {
    throw new Error('Invalid relay telemetry configuration');
  }
  const lastLog = new Date(end.getTime() + HOUR_MS);
  const projection = ['start_ms', 'end_ms', ...Object.values(COUNTERS)]
    .map((field) => `${field} = tolong(bucket.${field})`).join(', ');
  const query = [
    'ContainerAppConsoleLogs_CL',
    `| where ContainerAppName_s == '${appName}' and Log_s startswith '${PREFIX}'`,
    `| extend bucket = parse_json(substring(Log_s, ${PREFIX.length}))`,
    `| project instance = ContainerGroupName_s, ${projection}`,
    `| where start_ms >= ${start.getTime()} and end_ms <= ${end.getTime()}`,
  ].join(' ');
  const rows = runAz([
    'monitor', 'log-analytics', 'query', '--workspace', workspace,
    '--timespan', `${start.toISOString()}/${lastLog.toISOString()}`,
    '--analytics-query', query,
  ]);
  if (!Array.isArray(rows)) throw new Error('Invalid relay telemetry query response');
  return summarizeStreamUsage(rows, start.getTime(), end.getTime());
}
