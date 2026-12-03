import { spawnSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { resolve } from 'node:path';
import { collectStreamUsage as queryStreamUsage } from './stream-usage.mjs';

const HOUR_MS = 60 * 60 * 1000;
const DAY_MS = 24 * HOUR_MS;
const BRT_OFFSET_MS = -3 * HOUR_MS;
const SESSION_TTL_MS = 30 * DAY_MS;
const WEBHOOK_TIMEOUT_MS = 15_000;
const AZURE_TIMEOUT_MS = 60_000;
const MAX_TABLE_PAGES = 128;
const EMBED_COLOR = 0xff5a1f;

export const DEFAULT_CONFIG = Object.freeze({
  account: 'orangealpha0d8d5893e69a3',
  resourceGroup: 'orange-rg',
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

function streamField(stream) {
  if (stream.status === 'unavailable') return 'Stream telemetry unavailable for this day.';
  if (stream.status === 'collecting') return 'Still collecting stream telemetry; no usable samples for this day.';

  const lines = [
    `**${displayDuration(stream.roomMs)}** hosted · **${displayDuration(stream.viewerMs)}** viewer time`,
    `**${displayDuration(stream.watchedRoomMs)}** hosted with at least one viewer`,
    `${displayNumber(stream.streamsStarted)} rooms opened · ${displayNumber(stream.viewerJoins)} viewer joins`,
    `Peak on one relay instance: ${displayNumber(stream.peakRooms)} rooms · ${displayNumber(stream.peakViewers)} viewers`,
    stream.coverageMs < DAY_MS
      ? `Partial coverage: **${displayDuration(stream.coverageMs)} of 24h** sampled.`
      : 'Coverage: **24h** sampled.',
  ];
  return lines.join('\n');
}

export function buildCard(data) {
  const { asOf, start, end } = data;
  const day = brtDate(start, { year: 'numeric', month: 'long', day: 'numeric' });
  const startDay = brtDate(start, { month: 'short', day: 'numeric' });
  const endDay = brtDate(end, { month: 'short', day: 'numeric' });
  const fields = [
    { name: '🎬 Stream activity', value: streamField(data.stream) },
    {
      name: '👤 Discord accounts · snapshot',
      value: `${displayNumber(data.registeredProfiles)} saved profiles\n` +
        `${displayNumber(data.validSessionAccounts)} accounts with an unexpired saved session`,
      inline: true,
    },
    {
      name: '🔑 Yesterday’s sign-ins',
      value: `${displayNumber(data.loginAccounts)} Discord accounts\n` +
        `${displayNumber(data.loginSessions)} saved sign-in sessions`,
      inline: true,
    },
    {
      name: '🚀 Current beta',
      value: data.release ? `**v${data.release.version}**` : 'Version unavailable',
      inline: true,
    },
  ];
  if (Number.isSafeInteger(data.blobGets)) {
    fields.push({
      name: '📦 Public storage traffic',
      value: `${displayNumber(data.blobGets)} successful anonymous Blob GET requests across public blobs`,
    });
  }
  return {
    username: 'Orange usage',
    allowed_mentions: { parse: [] },
    embeds: [{
      title: '🍊 Orange Daily',
      description: `**Yesterday in Curitiba — ${day}**\n` +
        `${startDay}, 00:00 → ${endDay}, 00:00 BRT (UTC−3)`,
      color: EMBED_COLOR,
      fields,
      timestamp: asOf.toISOString(),
      footer: {
        text: 'Stream figures come from relay signalling. Account figures use saved Discord sessions and profiles.',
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

function distinctDiscordIds(rows, property) {
  const ids = new Set();
  for (const row of rows) {
    const id = propertyValue(row, property);
    // Keep snowflakes as strings: converting to Number can merge distinct IDs.
    if (typeof id === 'string' && /^[1-9]\d{0,19}$/.test(id) &&
        (id.length < 20 || id <= '18446744073709551615')) {
      ids.add(id);
    }
  }
  return ids.size;
}

const BLOB_GET_FILTER = "ApiName eq 'GetBlob' and ResponseType eq 'Success' and Authentication eq 'Anonymous'";

function metricArgs(resourceId, start, end) {
  return [
    'monitor', 'metrics', 'list',
    '--resource', resourceId,
    '--metrics', 'Transactions',
    '--aggregation', 'Total',
    '--interval', 'PT1H',
    '--start-time', start.toISOString(),
    '--end-time', end.toISOString(),
    '--filter', BLOB_GET_FILTER,
  ];
}

function storageResourceId(config) {
  const subscriptionId = config.subscriptionId || process.env.AZURE_SUBSCRIPTION_ID;
  if (!subscriptionId) throw new Error('AZURE_SUBSCRIPTION_ID is required');
  return `/subscriptions/${subscriptionId}/resourceGroups/${config.resourceGroup}` +
    `/providers/Microsoft.Storage/storageAccounts/${config.account}/blobServices/default`;
}

export function sumBlobGets(payload, start, end) {
  const metric = Array.isArray(payload?.value)
    ? payload.value.find((row) => row?.name?.value === 'Transactions')
    : null;
  if (metric?.errorCode !== 'Success' || !Array.isArray(metric.timeseries) || metric.timeseries.length !== 1) {
    return null;
  }
  const points = metric.timeseries[0]?.data;
  if (!Array.isArray(points)) return null;

  const hourTotals = new Map();
  for (const point of points) {
    const time = Date.parse(point?.timeStamp);
    const offset = time - start.getTime();
    if (!Number.isFinite(time) || offset < 0 || time >= end.getTime() || offset % HOUR_MS !== 0 ||
        hourTotals.has(time) || !Number.isSafeInteger(point.total) || point.total < 0) {
      return null;
    }
    hourTotals.set(time, point.total);
  }
  if (hourTotals.size !== (end - start) / HOUR_MS) return null;
  return [...hourTotals.values()].reduce((sum, total) => sum + total, 0);
}

function optionalBlobGets({ config, start, end, runAz }) {
  try {
    const payload = runAz(metricArgs(storageResourceId(config), start, end));
    return sumBlobGets(payload, start, end);
  } catch {
    return null;
  }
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
        result.coverageMs === 0 || result.coverageMs > end - start) {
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
  const blobGets = optionalBlobGets({ config, start, end, runAz });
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
    blobGets,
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
    resourceGroup: process.env.ORANGE_RESOURCE_GROUP || DEFAULT_CONFIG.resourceGroup,
    table: process.env.ORANGE_SESSION_TABLE || DEFAULT_CONFIG.table,
    subscriptionId: process.env.AZURE_SUBSCRIPTION_ID,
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
