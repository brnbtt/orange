import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  buildCard,
  collectUsage,
  postWebhook,
  queryTableRows,
  validateWebhookUrl,
} from './daily-usage-report.mjs';

const start = new Date('2026-09-06T03:00:00Z');
const end = new Date('2026-09-07T03:00:00Z');
// It is still September 7 in Curitiba, despite the UTC date having advanced.
const now = new Date('2026-09-08T02:59:59Z');
const config = {
  account: 'orange',
  table: 'sessions',
  manifestUrl: 'https://example.invalid/manifest.json',
  workspace: 'test-workspace',
};
const emptyPage = { items: [], nextMarker: {} };
const manifest = {
  ok: true,
  json: async () => ({ schema: 1, channel: 'beta', version: '1.1.0' }),
};
const installer = (version, count) => ({
  name: `orange-setup-${version}.exe`, state: 'uploaded', download_count: count,
});
const release = (tag, assets, draft = false) => ({ tag_name: tag, assets, draft });
const releasePage = (rows, link) => ({
  ok: true,
  headers: new Headers(link ? { link } : undefined),
  json: async () => rows,
});
const fetchRelease = async (url) => url === config.manifestUrl
  ? manifest
  : releasePage([release('v1.1.0', [installer('1.1.0', 2)])]);

function cardField(embed, name) {
  return embed.fields.find((field) => field.name.endsWith(name));
}

test('counts only published GitHub installer assets across pages, including a measured zero', async () => {
  const requests = [];
  const pages = [
    releasePage([
      release('v1.1.0', [installer('1.1.0', 0), { name: 'orange-beta.json', download_count: 600 }]),
      release('v2.0.0', [installer('2.0.0', 300)], true),
      release('alpha-latest', [{ name: 'orange-alpha-launcher.zip', download_count: 200 }]),
      release('v0.9.9', [installer('0.9.8', 100)]),
    ], '<https://example.invalid/untrusted>; rel="next"'),
    releasePage([release('v1.0.0', [installer('1.0.0', 1234)])]),
  ];
  const data = await collectUsage({
    now, config: { ...config, workspace: '' }, runAz: () => emptyPage,
    fetchImpl: async (url) => {
      if (url === config.manifestUrl) return manifest;
      requests.push(url);
      return pages.shift();
    },
  });
  assert.deepEqual(requests, [1, 2].map((page) =>
    `https://api.github.com/repos/brnbtt/orange/releases?per_page=100&page=${page}`));
  assert.deepEqual(data.downloads, { total: 1234, current: 0 });
  const field = cardField(buildCard(data).embeds[0], 'GitHub installer downloads');
  assert.match(field.value, /\*\*1,234\*\* across releases · \*\*0\*\* on v1\.1\.0/);
  assert.match(field.value, /Website and in-app downloads use Azure/);
});

test('does not present a partial, malformed, or missing GitHub count as zero', async () => {
  const first = releasePage([release('v1.0.0', [installer('1.0.0', 4)])], '<next>; rel="next"');
  for (const second of [
    { ok: false },
    releasePage([release('v1.0.0', [installer('1.0.0', 4)])]),
    releasePage([release('v1.1.0', [installer('1.1.0', -1)])]),
  ]) {
    const pages = [first, second];
    const data = await collectUsage({
      now, config: { ...config, workspace: '' }, runAz: () => emptyPage,
      fetchImpl: async (url) => url === config.manifestUrl ? manifest : pages.shift(),
    });
    assert.equal(data.downloads, null);
    const [embed] = buildCard(data).embeds;
    assert.match(cardField(embed, 'GitHub installer downloads').value, /^GitHub counts unavailable/);
    assert.match(cardField(embed, 'Windows beta').value, /^\*\*v1\.1\.0\*\*/);
  }
  const data = await collectUsage({
    now, config: { ...config, workspace: '' }, runAz: () => emptyPage,
    fetchImpl: async (url) => url === config.manifestUrl ? manifest
      : releasePage([release('v1.0.0', [installer('1.0.0', 4)])]),
  });
  assert.deepEqual(data.downloads, { total: 4, current: null });
  assert.doesNotMatch(cardField(buildCard(data).embeds[0], 'GitHub installer downloads').value, /v1\.1\.0/);
});

test('fails on malformed or looping Table pagination instead of posting partial counts', () => {
  const query = (runAz) => queryTableRows({
    account: config.account,
    table: config.table,
    filter: "PartitionKey eq 'profile'",
    select: ['RowKey'],
    runAz,
  });
  for (const payload of [null, [], { items: [] }, { items: [{ RowKey: '1' }], nextMarker: 'next' }]) {
    assert.throws(() => query(() => payload), /invalid page/);
  }
  assert.throws(
    () => query(() => ({ items: [], nextMarker: { PartitionKey: 'profile' } })),
    /invalid continuation marker/,
  );
  const markers = ['a', 'b', 'a'];
  assert.throws(() => query(() => ({
    items: [{ RowKey: '1' }], nextMarker: { nextrowkey: markers.shift() },
  })), /repeated a continuation marker/);
});

test('uses the completed Curitiba day, real pagination, and canonical distinct Discord IDs', async () => {
  const timestamp = (value) => String(Date.parse(value) / 1000);
  const session = (Id, time) => ({ Id, RowKey: 'not-an-account', CreatedAt: timestamp(time) });
  const id = '9007199254740992';
  const otherId = '9007199254740993';
  const calls = [];
  const runAz = (args) => {
    calls.push(args);
    if (args.includes("PartitionKey eq 'profile'")) {
      return args.includes('--marker')
        ? { items: [{ RowKey: id }, { RowKey: otherId }, { RowKey: 'invalid' }], nextMarker: {} }
        : { items: [], nextMarker: { nextpartitionkey: 'profile', nextrowkey: 'continuation=' } };
    }
    return { items: [
      session(id, '2026-09-06T03:00:00Z'),
      session(id, '2026-09-06T03:00:01Z'),
      session(otherId, '2026-09-07T02:59:59Z'),
      session(undefined, '2026-09-07T02:59:59Z'),
      session('00042', '2026-09-07T02:59:59Z'),
      session('3', '2026-09-07T03:00:00Z'),
      session('4', '2026-09-06T02:59:59Z'),
      session('5', '2026-08-09T02:59:59Z'),
      session('6', '2026-08-09T03:00:00Z'),
      session('7', '2026-09-08T03:00:00Z'),
      { Id: '8', CreatedAt: '20260907' + 'x' },
    ], nextMarker: {} };
  };
  const data = await collectUsage({
    now, config, runAz, fetchImpl: fetchRelease,
    collectStreamUsage: async (request) => {
      assert.deepEqual(request, { workspace: config.workspace, appName: 'orange-relay', start, end, runAz });
      return {
        roomMs: 4_680_000, viewerMs: 5_400_000, watchedRoomMs: 2_400_000,
        streamsStarted: 2, viewerJoins: 4, peakRooms: 1, peakViewers: 3, coverageMs: 64_800_000,
        busiestHour: 23,
      };
    },
  });
  assert.deepEqual(data.start, start);
  assert.deepEqual(data.end, end);
  assert.deepEqual(calls[1].slice(-3), ['--marker', 'nextpartitionkey=profile', 'nextrowkey=continuation=']);
  assert.deepEqual(calls[2].slice(calls[2].indexOf('--select') + 1, -2), ['PartitionKey', 'Id', 'CreatedAt']);
  assert.equal(calls.length, 3);
  assert.equal(data.registeredProfiles, 2);
  assert.equal(data.validSessionAccounts, 5);
  assert.equal(data.loginAccounts, 2);
  assert.equal(data.loginSessions, 5);
  const [embed] = buildCard(data).embeds;
  assert.equal(embed.color, 0xff5a1f);
  assert.match(embed.description, /Sunday, September 6, 2026.*\n00:00–24:00 · Curitiba \(UTC−3\)/);
  assert.match(embed.author.icon_url, /\/logo\.png$/);
  assert.ok(embed.fields.slice(0, 3).every((field) => field.inline));
  assert.equal(cardField(embed, 'On air').value, '**1h 18m** hosted');
  assert.equal(cardField(embed, 'In the audience').value, '**1h 30m** viewer time');
  assert.equal(cardField(embed, 'With company').value, '**40m** with a viewer\n51% of hosted time');
  assert.match(cardField(embed, 'Room activity').value, /23:00–24:00 BRT.*\nPartial day · .*18h of 24h.*sampled/);
  assert.match(cardField(embed, 'Accounts · snapshot').value, /2.*saved profiles\n.*5.*unexpired session/);
  assert.match(cardField(embed, 'Yesterday’s sign-ins').value, /2.*Discord accounts\n.*5.*saved sign-ins/);
  assert.match(cardField(embed, 'Windows beta').value, /^\*\*v1\.1\.0\*\*\n\[Get Orange\]/);
  assert.match(cardField(embed, 'GitHub installer downloads').value, /\*\*2\*\* across releases · \*\*2\*\* on v1\.1\.0/);
});

test('separates unavailable streams, collecting, and a sampled day with no streams', async () => {
  const runAz = () => emptyPage;
  const getCard = async (result, workspace = config.workspace) => buildCard(await collectUsage({
    now, config: { ...config, workspace }, runAz, fetchImpl: async () => ({ ok: false }),
    collectStreamUsage: async () => {
      if (result instanceof Error) throw result;
      return result;
    },
  })).embeds[0];
  const unavailable = await getCard(new Error('test workspace error'));
  const unconfigured = await getCard(null, '');
  const collecting = await getCard(null);
  const invalid = await getCard({ coverageMs: 900 });
  const idle = await getCard({
    roomMs: 0, viewerMs: 0, watchedRoomMs: 0, streamsStarted: 0,
    viewerJoins: 0, peakRooms: 0, peakViewers: 0, coverageMs: 86_400_000,
  });
  assert.match(unavailable.fields[0].value, /unavailable/);
  assert.match(unconfigured.fields[0].value, /unavailable/);
  assert.match(collecting.fields[0].value, /No relay samples yet/);
  assert.match(invalid.fields[0].value, /No relay samples yet/);
  assert.equal(cardField(idle, 'On air').value, '**0m** hosted');
  assert.equal(cardField(idle, 'In the audience').value, '**0m** viewer time');
  assert.match(cardField(idle, 'Room activity').value, /\*\*24h\*\* sampled/);
  assert.doesNotMatch(cardField(idle, 'Room activity').value, /Busiest/);
  assert.match(cardField(unavailable, 'Windows beta').value, /^Version unavailable/);
});

test('rejects non-Discord webhook URLs', () => {
  assert.throws(() => validateWebhookUrl('https://example.invalid/hook'), /Discord/);
  assert.throws(() => validateWebhookUrl('http://discord.com/api/webhooks/1/token'), /HTTPS/);
});

test('requests a confirmed Discord message and avoids disclosing transport errors', async () => {
  let request;
  const payload = { embeds: [{ title: 'test' }] };
  await postWebhook(
    'https://discord.com/api/webhooks/123/token?thread_id=456&wait=false',
    payload,
    async (url, options) => {
      request = { url, options };
      return { ok: true, status: 200 };
    },
  );
  assert.equal(request.url.hostname, 'discord.com');
  assert.equal(request.url.searchParams.get('wait'), 'true');
  assert.equal(request.url.searchParams.get('thread_id'), '456');
  assert.equal(request.options.redirect, 'error');
  assert.deepEqual(JSON.parse(request.options.body), payload);
  await assert.rejects(postWebhook('https://discord.com/api/webhooks/123/token', payload, async () => {
    throw new Error('test transport error with credential');
  }), { message: 'Discord webhook request failed' });
});

test('workflow schedules the report without embedding credentials', () => {
  const workflowPath = fileURLToPath(
    new URL('../.github/workflows/daily-usage-report.yml', import.meta.url),
  );
  assert.ok(existsSync(workflowPath));
  const workflow = readFileSync(workflowPath, 'utf8');
  assert.match(workflow, /cron:\s*['"]17 12 \* \* \*['"]/);
  assert.match(workflow, /id-token:\s*write/);
  assert.match(workflow, /azure\/login@v3/);
  assert.match(workflow, /secrets\.DISCORD_WEBHOOK_URL/);
  assert.match(workflow, /secrets\.AZURE_CLIENT_ID/);
  assert.match(workflow, /secrets\.AZURE_TENANT_ID/);
  assert.match(workflow, /secrets\.AZURE_SUBSCRIPTION_ID/);
  assert.match(workflow, /DRY_RUN/);
  assert.match(workflow, /node automation\/daily-usage-report\.mjs/);
  assert.doesNotMatch(workflow, /https:\/\/discord(?:app)?\.com\/api\/webhooks\//);
});
