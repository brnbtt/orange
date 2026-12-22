import { spawnSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { resolve } from 'node:path';
import { collectStreamUsage as queryStreamUsage } from './stream-usage.mjs';

const HOUR_MS = 60 * 60 * 1000;
const DAY_MS = 24 * HOUR_MS;
const BRT_OFFSET_MS = -3 * HOUR_MS;
const SESSION_TTL_MS = 30 * DAY_MS;
const VERSION_WINDOW_DAYS = 7;
const OLDER_VERSIONS_SHOWN = 3;
const WEBHOOK_TIMEOUT_MS = 15_000;
const AZURE_TIMEOUT_MS = 60_000;
const MAX_TABLE_PAGES = 128;
const EMBED_COLOR = 0xff5a1f;
const ORANGE_SITE = 'https://orangealpha0d8d5893e69a3.z15.web.core.windows.net/';

export const DEFAULT_CONFIG = Object.freeze({
  account: 'orangealpha0d8d5893e69a3',
  table: 'sessions',
  appName: 'orange-relay',
  manifestUrl:
    'https://orangealpha0d8d5893e69a3.blob.core.windows.net/releases/orange-beta.json',
});

function previousBrtDay(asOf) {
  const midnight = new Date(asOf.getTime() + BRT_OFFSET_MS);
  midnight.setUTCHours(0, 0, 0, 0);
  const end = new Date(midnight.getTime() - BRT_OFFSET_MS);
  return { start: new Date(end.getTime() - DAY_MS), end };
}

function displayNumber(value) {
  return `**${value.toLocaleString('en-US')}**`;
}

function displayCount(value, noun) {
  return `${displayNumber(value)} ${value === 1 ? noun : `${noun}s`}`;
}

function displayDuration(ms) {
  if (ms === 0) return '0m';
  const minutes = Math.floor(ms / 60_000);
  if (minutes === 0) return '<1m';
  const hours = Math.floor(minutes / 60);
  const remainder = minutes % 60;
  if (hours === 0) return `${remainder}m`;
  return remainder ? `${hours}h ${remainder}m` : `${hours}h`;
}

function brtDate(date, localeOptions) {
  return new Date(date.getTime() + BRT_OFFSET_MS).toLocaleDateString('en-US', {
    ...localeOptions,
    timeZone: 'UTC',
  });
}

function displayShare(part, whole) {
  const percent = 100 * part / whole;
  if (percent > 0 && percent < 1) return '<1%';
  if (percent > 99 && part < whole) return '>99%';
  return `${Math.round(percent)}%`;
}

function streamFields(stream) {
  if (stream.status !== 'available') {
    return [{
      name: '🎬 On air',
      value: stream.status === 'collecting'
        ? 'The relay logged no usage for this day.'
        : 'Relay usage logs could not be read for this day.',
    }];
  }

  const audienceShare = stream.roomMs > 0
    ? `\n${displayShare(stream.watchedRoomMs, stream.roomMs)} of hosted time`
    : '';
  const activity = [
    `${displayCount(stream.streamsStarted, 'room')} opened · ${displayCount(stream.viewerJoins, 'viewer join')}`,
    `Most at once: ${displayCount(stream.peakRooms, 'room')} · ${displayCount(stream.peakViewers, 'viewer')}`,
  ];
  if (Number.isInteger(stream.busiestHour) && stream.busiestHour >= 0 && stream.busiestHour < 24) {
    const hour = String(stream.busiestHour).padStart(2, '0');
    const next = String(stream.busiestHour + 1).padStart(2, '0');
    activity.push(`Busiest hour by viewer time: **${hour}:00–${next}:00**`);
  }
  activity.push(stream.coverageMs === DAY_MS
    ? 'Relay logs cover the full day'
    : `Relay logs cover **${displayDuration(stream.coverageMs)} of 24h**; the rest is not counted`);

  return [
    { name: '🎬 On air', value: `**${displayDuration(stream.roomMs)}** hosted`, inline: true },
    {
      name: '🍿 In the audience', value: `**${displayDuration(stream.viewerMs)}** viewer time`, inline: true,
    },
    {
      name: '👀 With company',
      value: `**${displayDuration(stream.watchedRoomMs)}** with a viewer${audienceShare}`,
      inline: true,
    },
    { name: '📡 Room activity', value: activity.join('\n') },
  ];
}

function utcDate(date) {
  return date.toLocaleDateString('en-US', { month: 'long', day: 'numeric', timeZone: 'UTC' });
}

function compareVersions(a, b) {
  const [left, right] = [a, b].map((version) => version.split('.').map(Number));
  const part = left.findIndex((value, index) => value !== right[index]);
  return part < 0 ? 0 : left[part] - right[part];
}

function versionField(versions, release) {
  const name = '🔄 On the latest version';
  if (versions.status !== 'available') {
    return {
      name,
      value: versions.status === 'collecting'
        ? 'Nothing recorded yet. This fills in once the updated relay is running and people open Orange.'
        : 'Version records could not be read, so this is unknown today.',
    };
  }

  const { total, counts, since, startedOn } = versions;
  const period = startedOn
    ? `since ${utcDate(startedOn)}, when counting began. That is not a full week yet`
    : `since ${utcDate(since)} (${VERSION_WINDOW_DAYS} days, UTC)`;
  if (total === 0) {
    return { name, value: `No signed-in account has had Orange open ${period}.` };
  }

  const list = (entries) => entries.map(({ version, count }) => `v${version} (${count})`).join(' · ');
  const lines = [];
  if (release) {
    const current = counts.find(({ version }) => version === release.version)?.count ?? 0;
    const people = total === 1 ? 'person' : 'people';
    lines.push(`**${current} of ${total}** ${people} on v${release.version}`);
    const older = counts.filter(({ version }) => compareVersions(version, release.version) < 0);
    const newer = counts.filter(({ version }) => compareVersions(version, release.version) > 0);
    if (older.length) {
      const rest = older.slice(OLDER_VERSIONS_SHOWN).reduce((sum, { count }) => sum + count, 0);
      lines.push(`Older: ${list(older.slice(0, OLDER_VERSIONS_SHOWN))}${rest ? ` · earlier (${rest})` : ''}`);
    }
    if (newer.length) lines.push(`Newer than the release: ${list(newer)}`);
  } else {
    lines.push('The latest version is unknown today, so this only shows what people use.');
    lines.push(list(counts.slice(0, OLDER_VERSIONS_SHOWN + 1)));
  }
  lines.push(`Signed-in accounts that had Orange open ${period}. People who are not signed in cannot be counted.`);
  return { name, value: lines.join('\n') };
}
export function buildCard(data) {
  const { asOf, start, release } = data;
  const day = brtDate(start, { weekday: 'long', year: 'numeric', month: 'long', day: 'numeric' });
  const fields = [
    ...streamFields(data.stream),
    versionField(data.versions, release),
    {
      name: '🔑 Yesterday’s sign-ins',
      value: `${displayCount(data.loginAccounts, 'Discord account')}\n` +
        displayCount(data.loginSessions, 'sign-in'),
      inline: true,
    },
    {
      name: '👤 Accounts',
      value: `${displayNumber(data.registeredProfiles)} saved in total\n` +
        `${displayNumber(data.validSessionAccounts)} signed in within 30 days`,
      inline: true,
    },
    {
      name: '🚀 Latest version',
      value: `${release ? `**v${release.version}** for Windows` : 'Unknown today'}\n` +
        `[Get Orange](${ORANGE_SITE}#download)`,
      inline: true,
    },
  ];
  return {
    username: 'Orange usage',
    allowed_mentions: { parse: [] },
    embeds: [{
      author: { name: 'Orange · Game streaming', icon_url: `${ORANGE_SITE}logo.png`, url: ORANGE_SITE },
      title: 'Orange Daily',
      description: `**${day}**\n00:00–24:00 · Curitiba (UTC−3)`,
      color: EMBED_COLOR,
      fields,
      timestamp: asOf.toISOString(),
      footer: {
        text: 'Activity and sign-ins are for the day above; versions and accounts are as of this post. ' +
          'Hosted and viewer time add up across rooms and viewers.',
      },
    }],
  };
}

export function validateWebhookUrl(value) {
  let url;
  try {
    url = new URL(value);
  } catch {
    throw new Error('DISCORD_WEBHOOK_URL is not a valid Discord webhook URL');
  }
  const hostname = url.hostname.toLowerCase();
  if (url.protocol !== 'https:') {
    throw new Error('DISCORD_WEBHOOK_URL must use HTTPS');
  }
  if (!['discord.com', 'discordapp.com'].includes(hostname) ||
      !url.pathname.startsWith('/api/webhooks/')) {
    throw new Error('DISCORD_WEBHOOK_URL must be a Discord webhook URL');
  }
  return url;
}

function runAzJson(args) {
  const commandArgs = [...args, '--only-show-errors', '--output', 'json'];
  // Pass arguments through stdin on Windows so cmd.exe never interprets Kusto pipes.
  const windows = process.platform === 'win32';
  const result = spawnSync(
    windows ? 'powershell.exe' : 'az',
    windows ? ['-NoProfile', '-NonInteractive', '-Command',
      '[Console]::OutputEncoding = [Text.Encoding]::UTF8; $azArgs = ConvertFrom-Json ([Console]::In.ReadToEnd()); & az @azArgs; exit $LASTEXITCODE'] : commandArgs,
    {
      encoding: 'utf8',
      input: windows ? JSON.stringify(commandArgs) : undefined,
      maxBuffer: 16 * 1024 * 1024,
      timeout: AZURE_TIMEOUT_MS,
    },
  );
  if (result.error || result.status !== 0) {
    throw new Error(`Azure CLI command failed: az ${args.slice(0, 3).join(' ')}`);
  }
  try {
    return JSON.parse(result.stdout);
  } catch {
    throw new Error(`Azure CLI returned invalid JSON: az ${args.slice(0, 3).join(' ')}`);
  }
}

function propertyValue(row, name) {
  const value = row?.[name] ?? row?.[name.toLowerCase()];
  if (value && typeof value === 'object' && 'value' in value) return value.value;
  return value;
}

function tablePage(payload) {
  // `az storage entity query` emits {items, nextMarker}, with an empty
  // marker object at the end and lowercase keys on earlier pages.
  const marker = payload?.nextMarker;
  if (!Array.isArray(payload?.items) || !marker || typeof marker !== 'object' || Array.isArray(marker)) {
    throw new Error('Azure Table query returned an invalid page');
  }
  const continuation = [];
  for (const [key, value] of Object.entries(marker).sort()) {
    if (!['nextpartitionkey', 'nextrowkey'].includes(key) ||
        (value !== null && typeof value !== 'string')) {
      throw new Error('Azure Table query returned an invalid continuation marker');
    }
    if (value) continuation.push(`${key}=${value}`);
  }
  return { items: payload.items, continuation };
}

export function queryTableRows({ account, table, filter, select, runAz = runAzJson }) {
  const rows = [];
  const seen = new Set();
  let marker = [];
  for (let page = 0; page < MAX_TABLE_PAGES; page += 1) {
    const args = [
      'storage', 'entity', 'query',
      '--account-name', account,
      '--table-name', table,
      '--auth-mode', 'login',
      '--filter', filter,
      '--select', ...select,
      '--num-results', '1000',
    ];
    if (marker.length) args.push('--marker', ...marker);
    const { items, continuation } = tablePage(runAz(args));
    rows.push(...items);
    if (!continuation.length) return rows;
    const key = JSON.stringify(continuation);
    if (seen.has(key)) throw new Error('Azure Table query repeated a continuation marker');
    seen.add(key);
    marker = continuation;
  }
  throw new Error('Azure Table query exceeded its pagination limit');
}

function createdAt(row) {
  const raw = propertyValue(row, 'CreatedAt');
  if (typeof raw !== 'string' || !/^\d+$/.test(raw)) return Number.NaN;
  const seconds = Number(raw);
  return Number.isSafeInteger(seconds) ? seconds * 1000 : Number.NaN;
}

function isDiscordId(id) {
  // Keep snowflakes as strings: converting to Number can merge distinct IDs.
  return typeof id === 'string' && /^[1-9]\d{0,19}$/.test(id) &&
    (id.length < 20 || id <= '18446744073709551615');
}

function distinctDiscordIds(rows, property) {
  return new Set(rows.map((row) => propertyValue(row, property)).filter(isDiscordId)).size;
}

function utcDay(value) {
  if (typeof value !== 'string' || !/^\d{1,12}$/.test(value)) return null;
  return Number(value) * 1000;
}

function clientVersions({ config, asOf, runAz }) {
  let rows;
  try {
    rows = queryTableRows({
      account: config.account,
      table: config.table,
      filter: "PartitionKey eq 'client'",
      select: ['PartitionKey', 'RowKey', 'Version', 'LastSeenDay', 'Since'],
      runAz,
    });
  } catch {
    // The rest of the card is still worth sending.
    return { status: 'unavailable' };
  }
  if (!rows.length) return { status: 'collecting' };

  // Rows hold whole UTC days, so the window does too, today included.
  const since = Math.floor(asOf.getTime() / DAY_MS) * DAY_MS - (VERSION_WINDOW_DAYS - 1) * DAY_MS;
  const marker = rows.find((row) => propertyValue(row, 'RowKey') === 'collecting-since');
  const started = utcDay(propertyValue(marker, 'Since'));
  if (started === null) return { status: 'unavailable' };

  const counts = new Map();
  let total = 0;
  for (const row of rows) {
    const version = propertyValue(row, 'Version');
    const day = utcDay(propertyValue(row, 'LastSeenDay'));
    // The table keys one row per account, so each counts once.
    if (!isDiscordId(propertyValue(row, 'RowKey')) || day === null || day < since ||
        typeof version !== 'string' || !/^\d{1,5}\.\d{1,5}\.\d{1,5}$/.test(version)) continue;
    counts.set(version, (counts.get(version) ?? 0) + 1);
    total += 1;
  }
  return {
    status: 'available',
    total,
    counts: [...counts].map(([version, count]) => ({ version, count }))
      .sort((a, b) => compareVersions(b.version, a.version)),
    since: new Date(since),
    // The first day began partway through, so it is partial as well.
    startedOn: started >= since ? new Date(started) : null,
  };
}

async function optionalStreamUsage({ config, start, end, runAz, collectStreamUsage }) {
  if (!config.workspace) return { status: 'unavailable' };
  try {
    const collect = collectStreamUsage ?? queryStreamUsage;
    const result = await collect({
      workspace: config.workspace,
      appName: config.appName || DEFAULT_CONFIG.appName,
      start,
      end,
      runAz,
    });
    const fields = [
      'roomMs', 'viewerMs', 'watchedRoomMs', 'streamsStarted',
      'viewerJoins', 'peakRooms', 'peakViewers', 'coverageMs',
    ];
    if (!result || !fields.every((field) => Number.isSafeInteger(result[field]) && result[field] >= 0) ||
        result.coverageMs === 0 || result.coverageMs > end - start ||
        result.watchedRoomMs > Math.min(result.roomMs, result.viewerMs)) {
      return { status: 'collecting' };
    }
    return { ...result, status: 'available' };
  } catch {
    return { status: 'unavailable' };
  }
}

async function releaseVersion(url, fetchImpl) {
  try {
    const response = await fetchImpl(url, {
      signal: AbortSignal.timeout(10_000),
      headers: { accept: 'application/json' },
    });
    if (!response.ok) return null;
    const release = await response.json();
    if (release?.schema !== 1 || release?.channel !== 'beta' ||
        typeof release.version !== 'string' || !/^\d+\.\d+\.\d+$/.test(release.version)) {
      return null;
    }
    return { version: release.version };
  } catch {
    return null;
  }
}

export async function collectUsage({
  now = new Date(),
  runAz = runAzJson,
  fetchImpl = fetch,
  config = DEFAULT_CONFIG,
  collectStreamUsage,
} = {}) {
  const asOf = now instanceof Date ? now : new Date(now);
  if (Number.isNaN(asOf.getTime())) throw new Error('report time is invalid');
  const { start, end } = previousBrtDay(asOf);
  const profiles = queryTableRows({
    account: config.account,
    table: config.table,
    filter: "PartitionKey eq 'profile'",
    select: ['PartitionKey', 'RowKey'],
    runAz,
  });
  const sessions = queryTableRows({
    account: config.account,
    table: config.table,
    filter: "PartitionKey eq 'session'",
    select: ['PartitionKey', 'Id', 'CreatedAt'],
    runAz,
  });
  const activeCutoff = asOf.getTime() - SESSION_TTL_MS;
  const dayStart = start.getTime();
  const dayEnd = end.getTime();
  const recentSessions = sessions.filter((row) => {
    const time = createdAt(row);
    return time >= dayStart && time < dayEnd;
  });
  const activeSessions = sessions.filter((row) => {
    const time = createdAt(row);
    return time > activeCutoff && time <= asOf.getTime();
  });
  const versions = clientVersions({ config, asOf, runAz });
  const [stream, release] = await Promise.all([
    optionalStreamUsage({ config, start, end, runAz, collectStreamUsage }),
    releaseVersion(config.manifestUrl, fetchImpl),
  ]);
  return {
    asOf,
    start,
    end,
    validSessionAccounts: distinctDiscordIds(activeSessions, 'Id'),
    registeredProfiles: distinctDiscordIds(profiles, 'RowKey'),
    loginSessions: recentSessions.length,
    loginAccounts: distinctDiscordIds(recentSessions, 'Id'),
    versions,
    stream,
    release,
  };
}

export async function postWebhook(value, payload, fetchImpl = fetch) {
  const url = validateWebhookUrl(value);
  // With wait=false Discord can return success even when it did not save a message.
  url.searchParams.set('wait', 'true');
  if (!payload || !Array.isArray(payload.embeds) || payload.embeds.length === 0) {
    throw new Error('Discord webhook payload must contain an embed');
  }
  const body = JSON.stringify(payload);
  if (body.length > 6000) throw new Error('Discord webhook embed is too large');
  let response;
  try {
    response = await fetchImpl(url, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body,
      redirect: 'error',
      signal: AbortSignal.timeout(WEBHOOK_TIMEOUT_MS),
    });
  } catch {
    throw new Error('Discord webhook request failed');
  }
  if (!response.ok) throw new Error(`Discord webhook failed with HTTP ${response.status}`);
}

function configFromEnvironment() {
  return {
    ...DEFAULT_CONFIG,
    account: process.env.ORANGE_STORAGE_ACCOUNT || DEFAULT_CONFIG.account,
    table: process.env.ORANGE_SESSION_TABLE || DEFAULT_CONFIG.table,
    workspace: process.env.ORANGE_USAGE_WORKSPACE_ID,
    manifestUrl: process.env.ORANGE_RELEASE_MANIFEST_URL || DEFAULT_CONFIG.manifestUrl,
  };
}

export async function main() {
  const dryRun = process.argv.includes('--dry-run') || process.env.DRY_RUN === 'true';
  const webhook = process.env.DISCORD_WEBHOOK_URL;
  if (!dryRun && !webhook) throw new Error('DISCORD_WEBHOOK_URL is required');
  const card = buildCard(await collectUsage({ config: configFromEnvironment() }));
  if (dryRun) {
    console.log(JSON.stringify(card, null, 2));
    return;
  }
  await postWebhook(webhook, card);
  console.log('Daily Orange usage report sent to Discord');
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  main().catch((error) => {
    console.error(`[daily-usage-report] ${error instanceof Error ? error.message : String(error)}`);
    process.exitCode = 1;
  });
}
