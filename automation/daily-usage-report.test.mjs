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
const fetchRelease = async (url) => {
  assert.equal(url, config.manifestUrl);
  return manifest;
};

function cardField(embed, name) {
  return embed.fields.find((field) => field.name.endsWith(name));
}

const day = (date) => String(Date.parse(`${date}T00:00:00Z`) / 1000);
const seen = (RowKey, Version, date) => ({ RowKey, Version, LastSeenDay: day(date) });
const countingSince = (date) => ({ RowKey: 'collecting-since', Since: day(date) });

// The report runs at 02:59 UTC on September 8, so the window starts on the 2nd.
async function versionCard(rows, { released = true } = {}) {
  const data = await collectUsage({
    now, config: { ...config, workspace: '' },
    runAz: (args) => {
      if (!args.includes("PartitionKey eq 'client'")) return emptyPage;
      if (rows instanceof Error) throw rows;
      return { items: rows, nextMarker: {} };
    },
    fetchImpl: released ? fetchRelease : async () => ({ ok: false }),
  });
  return cardField(buildCard(data).embeds[0], 'On the latest version').value;
}

test('counts each recently seen account once, on the version it last reported', async () => {
  const value = await versionCard([
    countingSince('2026-08-01'),
    seen('1', '1.1.0', '2026-09-08'),
    seen('2', '1.1.0', '2026-09-02'),
    // Compared as numbers: 1.0.10 is newer than 1.0.9.
    seen('3', '1.0.9', '2026-09-07'), seen('4', '1.0.10', '2026-09-07'),
    seen('5', '1.0.8', '2026-09-07'), seen('6', '1.0.7', '2026-09-07'), seen('7', '1.0.6', '2026-09-07'),
    seen('8', '1.2.0', '2026-09-07'),
    // Outside the window, or not a row the relay writes.
    seen('9', '1.1.0', '2026-09-01'), seen('00042', '1.1.0', '2026-09-07'), seen('10', 'dev', '2026-09-07'),
    { RowKey: '11', Version: '1.1.0' },
  ]);
  assert.equal(value, [
    '**2 of 8** people on v1.1.0',
    'Older: v1.0.10 (1) · v1.0.9 (1) · v1.0.8 (1) · earlier (2)',
    'Newer than the release: v1.2.0 (1)',
    'Signed-in accounts that had Orange open since September 2 (7 days, UTC). People who are not signed in cannot be counted.',
  ].join('\n'));
});

test('says when version counts are missing or partial instead of showing zero', async () => {
  for (const [rows, expected] of [
    [[], /^Nothing recorded yet/],
    [new Error('test storage error'), /^Version records could not be read/],
    // Rows without the start marker cannot say what period they cover.
    [[seen('1', '1.1.0', '2026-09-07')], /^Version records could not be read/],
    [[countingSince('2026-09-06')], /^No signed-in account has had Orange open since September 6, when counting began/],
  ]) {
    const value = await versionCard(rows);
    assert.match(value, expected);
    assert.doesNotMatch(value, /\*\*0/);
  }
  const rows = (start) => [countingSince(start), seen('1', '1.1.0', '2026-09-07')];
  assert.match(await versionCard(rows('2026-09-02')), /^\*\*1 of 1\*\* person .*\n.*September 2, when counting began\. That is not a full week yet/);
  assert.match(await versionCard(rows('2026-09-01')), /since September 2 \(7 days, UTC\)/);

  const unreleased = await versionCard(rows('2026-08-01'), { released: false });
  assert.match(unreleased, /^The latest version is unknown today.*\nv1\.1\.0 \(1\)/);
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
    if (args.includes("PartitionKey eq 'client'")) return emptyPage;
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
  assert.equal(calls.length, 4);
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
  assert.match(cardField(embed, 'Room activity').value, /23:00–24:00.*\nRelay logs cover .*18h of 24h.*not counted/);
  assert.equal(cardField(embed, 'Accounts').value, '**2** saved in total\n**5** signed in within 30 days');
  assert.match(cardField(embed, 'Yesterday’s sign-ins').value, /2.*Discord accounts\n.*5.*sign-ins/);
  assert.match(cardField(embed, 'Latest version').value, /^\*\*v1\.1\.0\*\* for Windows\n\[Get Orange\]/);
  assert.ok(!JSON.stringify(embed).includes(id), 'the card must not name accounts');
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
  assert.match(unavailable.fields[0].value, /could not be read/);
  assert.match(unconfigured.fields[0].value, /could not be read/);
  assert.match(collecting.fields[0].value, /logged no usage/);
  assert.match(invalid.fields[0].value, /logged no usage/);
  assert.equal(cardField(idle, 'On air').value, '**0m** hosted');
  assert.equal(cardField(idle, 'In the audience').value, '**0m** viewer time');
  assert.match(cardField(idle, 'Room activity').value, /cover the full day/);
  assert.doesNotMatch(cardField(idle, 'Room activity').value, /Busiest/);
  assert.match(cardField(unavailable, 'Latest version').value, /^Unknown today/);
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
