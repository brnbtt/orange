# Daily Discord usage report

The scheduled GitHub Actions workflow at `.github/workflows/daily-usage-report.yml`
sends the Orange Daily card to the configured Discord webhook at 09:17 Curitiba
time (12:17 UTC), away from GitHub's top-of-hour load. The card covers
the previously completed Curitiba calendar day: midnight inclusive to the
following midnight exclusive, BRT (UTC−3). Account totals, the current beta,
and the GitHub download counters are snapshots taken when the job collects
them. A delayed job on the same Curitiba date still reports the same calendar day.

Run the workflow manually with `dry_run=true` to collect and print the card
without sending it. A normal run asks Discord to confirm that it created the
message. Re-running a sending job can create a second message for the same
day; the workflow has no delivery ledger.

## What the report measures

- **Hosted time** is sampled relay room time, including rooms without viewers.
  **Viewer time** sums time per attached viewer: two simultaneous viewers for
  one hour contribute two viewer-hours. **Hosted with a viewer** counts each
  room only once while it has at least one viewer, with its share of total
  observed hosted time. The card also shows observed room openings, viewer joins
  (including rejoins), and the highest room and viewer concurrency on a single
  relay instance. **Busiest sampled hour** is the Curitiba clock hour with the
  most combined observed viewer time; ties go to the earlier hour. It is omitted
  when the samples contain no viewer time.
  Authenticated and anonymous rooms and viewer connections are included. These
  figures measure relay signalling; they do not establish that media reached
  a player or played successfully.
- **Stream coverage** shows how much of yesterday the samples represent. A
  partially covered day reports observed activity over that coverage; missing
  time is neither extrapolated nor filled with zero. When there are no usable
  samples, the card says telemetry is still collecting. A missing workspace or
  failed query shows telemetry as unavailable. A covered, idle day can show
  measured zeros.
- **Saved profiles** counts distinct Discord IDs in the `profile` partition of
  the durable `sessions` table. It reflects accounts with a persisted social
  profile, which can be created by an already signed-in client. It is not a
  count of sign-ins, downloads, installations, or people currently using Orange.
- **Accounts with an unexpired saved session** counts distinct Discord IDs on
  session rows younger than the relay's 30-day lifetime at collection time.
  Local sign-out does not remove a persisted row, storage failures can leave a
  login in relay memory only, and the count does not measure activity.
- **Yesterday’s sign-ins** counts persisted OAuth session creations during the
  report day and the distinct Discord accounts on those rows. Repeat sign-ins
  can generate multiple rows; a row can be persisted before the desktop
  retrieves its login. Account counts use only valid Discord IDs, never the
  session row key, which identifies a token. Counts exclude anonymous launches.
- **GitHub installer downloads** sums GitHub's cumulative `download_count`
  across currently published, uploaded `orange-setup-<version>.exe` release
  assets. It also shows the count for the version currently advertised by the
  beta manifest when its GitHub installer exists. Manifest requests, source
  archives, diagnostic downloads, and Azure downloads are excluded. This is a
  count of downloads, including repeats, rather than a count of installs or
  people. The website and in-app updater use Azure, where account-wide Blob GETs
  do not identify installer downloads. Failed or incomplete GitHub queries show
  as unavailable.
- **Current beta** is the version advertised by the public `orange-beta.json`
  manifest at collection time. It does not measure which versions people use.

## One-time Azure setup

The workflow uses GitHub OIDC with `azure/login@v3`; it does not use a stored
Azure client secret. Create a service principal, configure a federated
credential for `brnbtt/orange` (the `main` branch or the repository's chosen
production environment), and save its client ID, tenant ID, and subscription
ID as GitHub Actions secrets.

Grant the service principal read access to the sessions table:

```powershell
$storageId = az storage account show `
  --resource-group orange-rg `
  --name orangealpha0d8d5893e69a3 `
  --query id -o tsv

az role assignment create `
  --assignee <AZURE_CLIENT_ID> `
  --role "Storage Table Data Reader" `
  --scope $storageId
```

The federated credential must match the workflow subject exactly. For a
branch-based trust that is typically:

```text
repo:brnbtt/orange:ref:refs/heads/main
```

Use the subject shown by the Azure Login action if the repository uses an
environment or a different branch trust. OIDC setup is intentionally left as
an Azure identity-administration step rather than creating credentials from a
workflow run.

For stream telemetry, set the GitHub repository variable
`ORANGE_USAGE_WORKSPACE_ID` to the Container Apps Log Analytics workspace ID
(`customerId`). The workflow passes the variable to the reporter. Grant
the workflow identity query access to that workspace, for example **Log
Analytics Reader** scoped to the workspace. The report queries `orange-relay` by
default. The account and download portions still run if stream telemetry is not
configured or cannot be queried.

## GitHub secrets

Set these four repository secrets. The webhook is entered interactively so it
never lands in the shell history or source tree:

```powershell
gh secret set DISCORD_WEBHOOK_URL --repo brnbtt/orange
gh secret set AZURE_CLIENT_ID --repo brnbtt/orange --body '<client-id>'
gh secret set AZURE_TENANT_ID --repo brnbtt/orange --body '<tenant-id>'
gh secret set AZURE_SUBSCRIPTION_ID --repo brnbtt/orange --body '<subscription-id>'
```

Because Discord webhook URLs are bearer credentials, rotate the webhook in
Discord if it has been shared somewhere public or in an issue/chat transcript.

## Manual verification

After the workflow is on the default branch and the secrets/roles exist, run a
dry collection:

```powershell
gh workflow run daily-usage-report.yml --repo brnbtt/orange -f dry_run=true
gh run watch --repo brnbtt/orange
```

The workflow sets `AZURE_CORE_OUTPUT=none`; the reporter explicitly captures
JSON from its queries without printing table rows or individual relay log
records. A normal run fails if Azure login or a required Table query fails,
including an invalid page, looping marker, or pagination limit. The card shows
stream, beta, and GitHub download availability separately.

Check the workflow's **state** as well as its run history if no card arrives.
GitHub can disable public-repository schedules after prolonged inactivity, and
can delay scheduled jobs. Inspect the state with `gh api
repos/brnbtt/orange/actions/workflows/daily-usage-report.yml --jq .state`.
