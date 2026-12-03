import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  buildCard,
  collectUsage,
  postWebhook,
  queryTableRows,
  sumBlobGets,
  validateWebhookUrl,
} from './daily-usage-report.mjs';

const start = new Date('2026-09-06T03:00:00Z');
const end = new Date('2026-09-07T03:00:00Z');
// It is still September 7 in Curitiba, despite the UTC date having advanced.
const now = new Date('2026-09-08T02:59:59Z');
const config = {
  account: 'orange',
  resourceGroup: 'orange-rg',
  table: 'sessions',
  subscriptionId: 'test-subscription',
  manifestUrl: 'https://example.invalid/manifest.json',
  workspace: 'test-workspace',
};
const emptyPage = { items: [], nextMarker: {} };
const fetchRelease = async () => ({
  ok: true,
  json: async () => ({ schema: 1, channel: 'beta', version: '1.1.0' }),
});

function blobMetric(total = 0) {
  return { value: [{
    name: { value: 'Transactions' },
    errorCode: 'Success',
    timeseries: [{ data: Array.from({ length: 24 }, (_, hour) => ({
      timeStamp: new Date(start.getTime() + hour * 3_600_000).toISOString(),
      total: hour === 0 ? total : 0,
    })) }],
  }] };
}

test('requires a complete set of Azure Monitor buckets and preserves measured zero', () => {
  assert.equal(sumBlobGets(blobMetric(17), start, end), 17);
  assert.equal(sumBlobGets(blobMetric(), start, end), 0);
  assert.equal(sumBlobGets(null, start, end), null);
  const sparse = blobMetric();
  sparse.value[0].timeseries[0].data.pop();
  assert.equal(sumBlobGets(sparse, start, end), null);
  const duplicate = blobMetric();
  duplicate.value[0].timeseries[0].data[1].timeStamp = start.toISOString();
  assert.equal(sumBlobGets(duplicate, start, end), null);
  const missing = blobMetric();
  missing.value[0].timeseries[0].data[23].total = null;
  assert.equal(sumBlobGets(missing, start, end), null);
  const failed = blobMetric();
  failed.value[0].errorCode = 'Failure';
  assert.equal(sumBlobGets(failed, start, end), null);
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
    if (args[0] === 'monitor') return blobMetric(17);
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
      };
    },
  });
  assert.deepEqual(data.start, start);
  assert.deepEqual(data.end, end);
  assert.deepEqual(calls[1].slice(-3), ['--marker', 'nextpartitionkey=profile', 'nextrowkey=continuation=']);
  assert.deepEqual(calls[2].slice(calls[2].indexOf('--select') + 1, -2), ['PartitionKey', 'Id', 'CreatedAt']);
  const metric = calls[3];
  assert.match(metric[metric.indexOf('--resource') + 1], /\/blobServices\/default$/);
  assert.equal(metric[metric.indexOf('--start-time') + 1], start.toISOString());
  assert.equal(metric[metric.indexOf('--end-time') + 1], end.toISOString());
  assert.equal(metric[metric.indexOf('--filter') + 1], "ApiName eq 'GetBlob' and ResponseType eq 'Success' and Authentication eq 'Anonymous'");
  assert.equal(data.registeredProfiles, 2);
  assert.equal(data.validSessionAccounts, 5);
  assert.equal(data.loginAccounts, 2);
  assert.equal(data.loginSessions, 5);
  const [embed] = buildCard(data).embeds;
  assert.equal(embed.color, 0xff5a1f);
  assert.match(embed.description, /Yesterday in Curitiba — September 6, 2026.*\nSep 6, 00:00 → Sep 7, 00:00 BRT \(UTC−3\)/);
  assert.match(embed.fields[0].value, /1h 18m.*hosted.*1h 30m.*viewer time/);
  assert.match(embed.fields[0].value, /40m.*at least one viewer/);
  assert.match(embed.fields[0].value, /18h of 24h.*sampled/);
  assert.match(embed.fields[1].value, /2.*saved profiles\n.*5.*unexpired saved session/);
  assert.match(embed.fields[2].value, /2.*Discord accounts\n.*5.*saved sign-in sessions/);
  assert.equal(embed.fields[3].value, '**v1.1.0**');
  assert.match(embed.fields[4].value, /17.*successful anonymous Blob GET requests/);
});

test('separates unavailable streams, collecting, and a sampled day with no streams', async () => {
  const runAz = (args) => {
    if (args[0] === 'monitor') throw new Error('test metric error');
    return emptyPage;
  };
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
  assert.match(collecting.fields[0].value, /collecting.*no usable samples/);
  assert.match(invalid.fields[0].value, /collecting.*no usable samples/);
  assert.match(idle.fields[0].value, /0m.*hosted.*0m.*viewer time/);
  assert.match(idle.fields[0].value, /Coverage: \*\*24h\*\*/);
  assert.equal(unavailable.fields.length, 4);
  assert.equal(unavailable.fields[3].value, 'Version unavailable');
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
  assert.match(workflow, /cron:\s*['"]0 12 \* \* \*['"]/);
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
