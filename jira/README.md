# Jira

Works with Jira issues from runbooks: steps that create, comment on, move, update, read
and search issues, and notifications that comment on an issue, open one, or move one to
a status when a run starts, fails, succeeds, runs long or waits for approval. Jira Cloud
and Jira Data Center (and Server). The plugin talks to Jira's REST API itself.

Needs OpSkills 0.43.0 or later.

## Set it up

1. **Install the plugin:** in OpSkills, a server admin opens **Settings > Plugins** and
   installs **Jira**.
2. **Make a token for an account that may work with the issues.**
   - **Jira Cloud:** sign in as that account at
     [id.atlassian.com](https://id.atlassian.com/manage-profile/security/api-tokens), then
     **Security > Create and manage API tokens > Create API token**. A token works with
     the account's own permissions. An account of its own for automation, a member of
     the projects it works in, is the tidy way.
   - **Jira Data Center:** a personal access token (**Profile > Personal Access
     Tokens**), or the account's password.
3. **Put the token in the vault:** **Settings > Workspace > Secrets**, for example
   `JIRA_TOKEN`.
4. **Add a connection:** **Settings > Workspace > Connections > New connection**, plugin
   **Jira**, a name like `jira`, and its settings (below). **Check** signs in and says as
   whom, on which site.

Steps and notifications then use the workspace's default Jira connection, or one picked
by name.

## The connection

| Setting | What it is |
|---|---|
| **Site address** | `https://your-site.atlassian.net`, or your Jira Data Center's address. HTTPS only (plain HTTP only to this machine). |
| **Email or user name** | Jira Cloud: the email of the account the token belongs to. Jira Data Center: empty for a personal access token, or a user name for its password. |
| **API token, personal access token or password** | A secret of the vault. |
| **CA certificate** | For a Jira Data Center whose certificate comes from your own CA: that CA's certificate, as PEM. |

## Steps

Every step runs **once for the whole run**, whatever the rollout, when every host has got
there: in a runbook for ten hosts going one at a time, "Create an issue" opens one issue
and every host gets its key, and a "Move an issue to a status" after the deploy runs
after the tenth host. One host runs the step; the others take its result and outputs.

| Step | What it does | Outputs |
|---|---|---|
| **Create an issue** | In a project, with a type, summary, description, priority, labels, assignee, parent and any other field as JSON. | `key`, `id`, `url` |
| **Comment on an issue** | Adds a comment. | `comment_id`, `url` |
| **Move an issue to a status** | Finds the transition its workflow has to that status (or a transition of that name) and takes it, with a resolution and a comment if given. An issue already there stays. | `status` |
| **Update an issue** | Changes its summary, description, priority or assignee (`none` unassigns), adds and removes labels, and sets other fields given as JSON. | |
| **Get an issue** | Reads it and shows a table. | `key`, `summary`, `status`, `category` (`todo`, `in_progress` or `done`), `assignee`, `priority`, `resolution`, `type`, `labels`, `reporter`, `created`, `updated`, `url`, and each field named in **More fields**, by its ID |
| **Search with JQL** | Shows the issues a query finds as a table, and can fail the step when it finds some (an open incident before a deploy) or none (no approved change). | `count`, `keys` (separated by commas), `first` |

Settings can use the runbook's values: `{{ inputs.version }}`, and
[shared values](https://github.com/opskills-app/opskills/blob/main/docs/runbooks.md#values-every-host-can-read)
like `{{ shared.ticket }}`. Values that differ from host to host, like `{{ host.name }}`
or a host's step outputs, can't go in a step that runs once for the run.

Text goes in Jira's wiki markup (`*bold*`, `{{code}}`, `[a link|https://...]`,
`{noformat}...{noformat}`), which Jira Cloud also takes through the API version this
plugin uses.

**Assignees:** on Jira Cloud an email address (the plugin finds the account; an account
that hides its email from others needs its account ID instead) or an account ID; on
Jira Data Center a user name.

**A deploy with its change ticket**, as a [runbook file](https://github.com/opskills-app/opskills/blob/main/docs/runbook-files.md):

```yaml
opskills: runbook/v1
slug: deploy-the-shop
name: Deploy the shop
targets:
  tags:
    - web
inputs:
  - name: version
    required: true
steps:
  - id: open
    name: Open the change
    plugin:
      name: jira
      step: create
      settings:
        PROJECT: OPS
        TYPE: Task
        SUMMARY: Deploy the shop {{ inputs.version }}
        LABELS: deploy
  - id: deploy
    name: Deploy
    run: /opt/shop/deploy.sh {{ inputs.version }} --change {{ steps.open.outputs.key }}
  - id: done
    name: Close the change
    plugin:
      name: jira
      step: move
      settings:
        ISSUE: '{{ steps.open.outputs.key }}'
        STATUS: Done
        COMMENT: Deployed {{ inputs.version }}.
```

**Stop when an incident is open:** a **Search with JQL** step with
`project = INC AND priority in (Highest, High) AND statusCategory != Done` and **Fail
the step when** `found`, before the steps that change anything.

## Notifications

Under a runbook's **Notifications**, pick **Plugin**, then **Jira** and one of:

| Notification | What it does |
|---|---|
| **Comment on an issue** | Comments on an issue, like the ticket the run was for: `{{ run.inputs.ticket }}`, or `{{ run.shared.ticket }}` when a step shared it. Left empty, the comment is the run's message with a link to it, and the end of a failed run's output. |
| **Open an issue** | Opens an issue about the run, like a bug when it fails. Left empty, its summary is the run's message and its description tells the runbook, the run, who started it, how long it took, the failed step and hosts, the inputs and the end of the output. It labels the issue `opskills-<runbook ID>`, and while such an issue is still open it comments on that one instead of opening another (switch off **One open issue at a time** for one issue each time). |
| **Move an issue to a status** | Moves an issue, by default to Done, with a comment. Left without an issue, it moves the open issues **Open an issue** opened for this runbook: so a runbook that opens a bug when it fails closes it when it succeeds again. |

OpSkills doesn't send a plugin's notification twice; the plugin itself tries a call
again only when Jira turned it away without doing anything (HTTP 429), so an issue is
never opened twice.

## When something is wrong

The step fails, or the run's page shows the notification as failed, with Jira's own
words: a field the project's screen doesn't have, a priority or issue type the site
doesn't know, a JQL mistake, an issue that doesn't exist or that the account can't
see, a workflow with no way to the status asked for (it lists where the issue can go).
A refused sign-in says what Jira Cloud and Data Center each expect. Calls that only read
are tried again when Jira is busy (429, 502 to 504), waiting as Jira asks.

## What it doesn't do

- Attachments, watchers, worklogs and links between issues.
- Jira Service Management's requests and approvals (its issues can be read, searched,
  commented on and moved like any).
- Text in Atlassian Document Format: Jira Cloud takes the wiki markup and keeps it.
- OAuth sign-in: a token or a password.

## Build and test

```sh
cargo test -p opskills-jira
cargo build -p opskills-jira
jira/tests/local.sh target/debug/opskills-jira
```

The last one runs the plugin against a stand-in for Jira (`tests/fake.py`) in both
forms: Jira Cloud (pages by token, `/rest/api/2/search` gone, accounts by ID) and Jira
Data Center (pages by count, user names, personal access tokens). It has a small
workflow, Jira's error answers, and a busy moment. Each release is also tried against a
real Jira Cloud site.

## License and warranty

Licensed under the [Apache License 2.0](../LICENSE). Unless required by applicable law or
agreed to in writing, it is distributed on an "AS IS" BASIS, WITHOUT WARRANTIES OR
CONDITIONS OF ANY KIND, either express or implied. See the License for the specific
language governing permissions and limitations under the License.
