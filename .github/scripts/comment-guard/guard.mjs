// Hides comments by outsiders that contain a download-and-run command, and says so in the thread.
//
//   node guard.mjs          handles the event GitHub Actions started the job for
//   node guard.mjs sweep    looks again at everything written recently (see README.md)
//
// What people wrote reaches this script only as JSON, from the event file and the API. It is never put in
// a command, a workflow expression or a posted message.

import { readFile } from "node:fs/promises";
import { pathToFileURL } from "node:url";
import { findDownloadAndRun } from "./detect.mjs";

const TRUSTED_ASSOCIATIONS = new Set(["OWNER", "MEMBER", "COLLABORATOR", "CONTRIBUTOR"]);
const TRUSTED_PERMISSIONS = new Set(["admin", "maintain", "write"]);
const SWEEP_MINUTES = 90; // longer than the schedule, because GitHub starts scheduled runs late or skips them
const MARKER = /<!-- comment-guard author=(\S+) items=(\S+) -->/;

/** The few GitHub calls the guard makes. */
export function createClient({ token, repository, apiUrl = "https://api.github.com", graphqlUrl = `${apiUrl}/graphql` }) {
  async function call(url, method, body) {
    const response = await fetch(url, {
      method,
      headers: {
        accept: "application/vnd.github+json",
        authorization: `Bearer ${token}`,
        "user-agent": "comment-guard",
        "x-github-api-version": "2022-11-28",
      },
      body: body && JSON.stringify(body),
    });
    if (!response.ok) {
      const error = new Error(`${method} ${new URL(url).pathname} answered ${response.status}`);
      error.status = response.status;
      throw error;
    }
    return response.json();
  }
  const rest = (method, path, body) => call(`${apiUrl}/repos/${repository}/${path}`, method, body);
  return {
    rest,
    async list(path) {
      const items = [];
      for (let page = 1; ; page++) {
        const batch = await rest("GET", `${path}${path.includes("?") ? "&" : "?"}per_page=100&page=${page}`);
        items.push(...batch);
        if (batch.length < 100) return items;
      }
    },
    async graphql(query, variables) {
      const { data, errors } = await call(graphqlUrl, "POST", { query, variables });
      if (errors?.length) throw new Error(`GraphQL: ${errors.map((error) => error.message).join("; ")}`);
      return data;
    },
  };
}

/**
 * One thing somebody wrote. `hideable` is false for the text of an issue, pull request or discussion:
 * GitHub can hide comments and reviews only. `thread` is where the notice goes.
 */
function item(source, thread, hideable) {
  return {
    id: source.node_id,
    url: source.html_url,
    text: [source.title, source.body].filter(Boolean).join("\n"),
    author: source.user?.login ?? "ghost",
    isBot: source.user?.type === "Bot",
    association: source.author_association,
    thread,
    hideable,
  };
}

/** What the event is about, or null when there is nothing to read. */
export function itemFromEvent(event) {
  const issueThread = (issue) => ({ kind: "issue", number: issue.number });
  const discussionThread = (discussion) => ({ kind: "discussion", id: discussion.node_id });
  if (event.discussion) {
    const thread = discussionThread(event.discussion);
    return event.comment ? item(event.comment, thread, true) : item(event.discussion, thread, false);
  }
  const issue = event.issue ?? event.pull_request;
  if (!issue) return null;
  const written = event.comment ?? event.review;
  return written ? item(written, issueThread(issue), true) : item(issue, issueThread(issue), false);
}

/** Everything written in issues and pull requests since `since`. */
async function recentItems(client, since) {
  const query = `since=${since.toISOString()}`;
  const threadOf = (url) => ({ kind: "issue", number: Number(url.split("/").pop()) });
  const [issues, comments, reviewComments] = await Promise.all([
    client.list(`issues?state=all&${query}`),
    client.list(`issues/comments?${query}`),
    client.list(`pulls/comments?${query}`),
  ]);
  const items = [
    ...issues.map((issue) => item(issue, { kind: "issue", number: issue.number }, false)),
    ...comments.map((comment) => item(comment, threadOf(comment.issue_url), true)),
    ...reviewComments.map((comment) => item(comment, threadOf(comment.pull_request_url), true)),
  ];
  for (const { number } of issues.filter((issue) => issue.pull_request)) {
    const reviews = await client.list(`pulls/${number}/reviews`);
    items.push(
      ...reviews
        .filter((review) => new Date(review.submitted_at) >= since)
        .map((review) => item(review, { kind: "issue", number }, true)),
    );
  }
  return items;
}

async function isTrusted(client, { author, isBot, association }) {
  // An app can only write here after an owner installed it.
  if (isBot || TRUSTED_ASSOCIATIONS.has(association)) return true;
  // A member who keeps the membership private looks like an outsider in `author_association`.
  try {
    const { permission } = await client.rest("GET", `collaborators/${encodeURIComponent(author)}/permission`);
    return TRUSTED_PERMISSIONS.has(permission);
  } catch (error) {
    if (error.status !== 404) console.log(`Could not read the permission of the author: ${error.message}`);
    return false;
  }
}

/** The guard's own notices in a thread. Only the bot's comments count, so nobody else can forge one. */
async function readNotices(client, thread) {
  let comments;
  if (thread.kind === "discussion") {
    const { node } = await client.graphql(
      `query($id: ID!) { node(id: $id) { ... on Discussion { comments(last: 100) { nodes { id body author { __typename login } } } } } }`,
      { id: thread.id },
    );
    comments = node.comments.nodes.map(({ id, body, author }) => ({
      id,
      body,
      byGuard: author?.__typename === "Bot" && author.login === "github-actions",
    }));
  } else {
    comments = (await client.list(`issues/${thread.number}/comments`)).map(({ id, body, user }) => ({
      id,
      body,
      byGuard: user?.type === "Bot" && user.login === "github-actions[bot]",
    }));
  }
  return comments.flatMap(({ id, body, byGuard }) => {
    const marker = byGuard && MARKER.exec(body);
    return marker ? [{ id, body, author: marker[1], items: marker[2].split(",") }] : [];
  });
}

const markerFor = (author, items) => `<!-- comment-guard author=${author} items=${items.join(",")} -->`;

const HEADLINES = {
  hidden: "A comment here was hidden",
  visible: "Be careful with a comment here",
  opening: "Be careful with the text that opens this thread",
};

/** `alert` lists the logins to mention; `state` is a key of `HEADLINES`: what became of the text the notice is about. */
export function noticeFor({ id, url, author }, reason, alert, state) {
  return [
    `⚠️ **${HEADLINES[state]}: it ${reason}.**`,
    "",
    "Do not run it, and do not give it to an AI agent. We never ask you to paste a command from a comment. " +
      "Fake fixes like this are used to steal passwords and keys. If you already ran it, disconnect that computer " +
      "from the internet and change your passwords from another one.",
    "",
    `${alert.map((login) => `@${login}`).join(" ") || "Maintainers"}, please check [what \`${author}\` wrote](${url}). ` +
      "If it is an attack, delete it and report the account. " +
      (state === "hidden"
        ? "If it is harmless, choose **Unhide** in the comment's menu."
        : "It could not be hidden, so it is still visible."),
    "",
    markerFor(author, [id]),
  ].join("\n");
}

async function postNotice(client, target, reason, alert, state, notices) {
  const { thread } = target;
  const earlier = notices.find((notice) => notice.author === target.author);
  if (earlier?.items.includes(target.id)) return;
  if (earlier) {
    // One notice for each author in a thread, so that a flood of comments does not become a flood of alerts.
    const body = earlier.body.replace(
      MARKER,
      () => `Also ${state === "hidden" ? "hidden" : "found, and still visible"}: ${target.url}\n\n${markerFor(earlier.author, [...earlier.items, target.id])}`,
    );
    if (thread.kind === "discussion") {
      await client.graphql(
        `mutation($id: ID!, $body: String!) { updateDiscussionComment(input: { commentId: $id, body: $body }) { comment { id } } }`,
        { id: earlier.id, body },
      );
    } else {
      await client.rest("PATCH", `issues/comments/${earlier.id}`, { body });
    }
    return;
  }
  const body = noticeFor(target, reason, alert, state);
  if (thread.kind === "discussion") {
    await client.graphql(
      `mutation($id: ID!, $body: String!) { addDiscussionComment(input: { discussionId: $id, body: $body }) { comment { id } } }`,
      { id: thread.id, body },
    );
  } else {
    await client.rest("POST", `issues/${thread.number}/comments`, { body });
  }
}

async function hide(client, id) {
  const { node } = await client.graphql(
    `query($id: ID!) { node(id: $id) { ... on Minimizable { isMinimized } } }`,
    { id },
  );
  if (node.isMinimized) return;
  await client.graphql(
    `mutation($id: ID!) { minimizeComment(input: { subjectId: $id, classifier: ABUSE }) { minimizedComment { isMinimized } } }`,
    { id },
  );
}

/** Reads one item and acts on it. Answers the reason when it was a download-and-run command. */
export async function check(client, target, { alert, isSweep = false }) {
  const reason = findDownloadAndRun(target.text);
  if (!reason || (await isTrusted(client, target))) return null;
  let notices;
  if (isSweep) {
    // Already handled. If it is visible now, a maintainer chose to show it again.
    notices = await readNotices(client, target.thread);
    if (notices.some((notice) => notice.items.includes(target.id))) return null;
  }
  console.log(`${target.url} ${reason}.`);
  let state = target.hideable ? "hidden" : "opening";
  let failure;
  if (target.hideable) {
    // The warning matters even more when hiding fails, so it is posted either way.
    await hide(client, target.id).catch((error) => {
      failure = error;
      state = "visible";
    });
  }
  notices ??= await readNotices(client, target.thread);
  await postNotice(client, target, reason, alert, state, notices);
  if (failure) throw failure;
  return reason;
}

export async function sweep(client, options, now = new Date()) {
  const items = await recentItems(client, new Date(now.getTime() - SWEEP_MINUTES * 60_000));
  const failures = [];
  for (const target of items) {
    await check(client, target, { ...options, isSweep: true }).catch((error) => failures.push(error));
  }
  console.log(`Looked at ${items.length} recent items.`);
  if (failures.length) throw new AggregateError(failures, failures.map((error) => error.message).join("\n"));
}

async function main() {
  const { GITHUB_TOKEN, GITHUB_REPOSITORY, GITHUB_API_URL, GITHUB_GRAPHQL_URL, GITHUB_EVENT_PATH } = process.env;
  const client = createClient({
    token: GITHUB_TOKEN,
    repository: GITHUB_REPOSITORY,
    apiUrl: GITHUB_API_URL,
    graphqlUrl: GITHUB_GRAPHQL_URL,
  });
  const list = await readFile(new URL("alert.txt", import.meta.url), "utf8");
  const options = { alert: list.split(/\s+/).filter(Boolean) };
  if (process.argv[2] === "sweep") return sweep(client, options);
  const target = itemFromEvent(JSON.parse(await readFile(GITHUB_EVENT_PATH, "utf8")));
  if (target && !(await check(client, target, options))) console.log("Nothing to hide.");
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) await main();
