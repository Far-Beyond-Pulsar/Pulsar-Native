# Comment guard

Attackers answer new issues with a fake fix: a command that downloads a script and runs it. The guard hides such
comments when an outsider posts them, warns the thread, and mentions the owners. The workflow is
[`comment-guard.yml`](../../workflows/comment-guard.yml).

## What it does

1. Somebody writes or edits a comment, a review, a discussion or an issue.
2. `detect.mjs` looks for commands that download and run code: PowerShell, cmd and Unix shells, one-line scripts,
   Windows tools such as `mshta`, encoded or split-up commands, and password-protected downloads.
3. `guard.mjs` leaves the author alone if they are a member, a collaborator, a past contributor, an installed app, or
   have write access.
4. Otherwise it hides the comment and posts one notice per author in that thread. The notice never repeats what was
   written.

GitHub cannot hide the text of an issue, a pull request or a discussion, so those only get the notice.

Hiding is not deleting: a maintainer can choose **Unhide** in the comment's menu, and the guard then leaves that
comment alone unless its author edits it.

Every 15 minutes a sweep reads what was written in the last 90. It is needed for reviews of pull requests from forks,
where GitHub gives the event a read-only token.

## Who is told

The notice mentions every login in [`alert.txt`](alert.txt), one per line. All repositories read the list on this
repository's `main`, so this is the only place to change it.

It lists people and not a team, because a workflow's own token cannot see the organization's teams, so its mention of
one notifies nobody. That would take a token that can read the organization's members.

## What it does not catch

- The few seconds before the comment is hidden, and the email GitHub has already sent.
- A command disguised in a way the rules don't know, a plain link to malware, or a harmful package or repository named
  by its ordinary name.
- Comments on a commit: hiding those needs permission to write code, which the guard should not have.

## Rules for changing it

- What people write is data. Read it from the event file or the API, and never put it in a `run:` line, a workflow
  expression or a posted message.
- The guard installs nothing and needs no secret. Keep it on Node's standard library.
- A new rule comes with an attack and a harmless look-alike in `detect.test.mjs`. Use `.example` addresses only.

```
node --test .github/scripts/comment-guard/*.test.mjs
```

## Using it in another repository

Add this file as `.github/workflows/comment-guard.yml`. It needs no secret, and it follows the rules on this
repository's `main`.

```yaml
name: Comment Guard

on:
  issues:
    types: [opened, edited]
  issue_comment:
    types: [created, edited]
  pull_request_review:
    types: [submitted, edited]
  pull_request_review_comment:
    types: [created, edited]
  schedule:
    - cron: "7,22,37,52 * * * *"

permissions: {}

jobs:
  guard:
    permissions:
      contents: read
      issues: write
      pull-requests: write
      discussions: write
    uses: Far-Beyond-Pulsar/Pulsar-Native/.github/workflows/comment-guard.yml@main
```

Add `discussion` and `discussion_comment`, both with `types: [created, edited]`, if the repository has discussions.
